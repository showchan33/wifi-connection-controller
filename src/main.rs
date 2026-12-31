use anyhow::{bail, Context, Result};
use serde::Deserialize;
use socket2::{Domain, Protocol, SockAddr, Socket, Type};
use std::collections::HashSet;
use std::env;
use std::fs;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::process::{Command, ExitCode};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Config {
    interface: String,
    dry_run: bool,
    log_level: String,
    monitor_interval_secs: u64,
    failures: u32,
    retry_interval_secs: u64,
    connect_timeout_secs: u64,
    check_timeout_secs: u64,
    verify_interval_secs: u64,
    verify_attempts: u32,
    restart_enabled: bool,
    restart_interval_secs: u64,
    dns_enabled: bool,
    dns_names: Vec<String>,
    internet: Vec<Endpoint>,
    lan: Vec<Endpoint>,
    candidates: Vec<Candidate>,
}
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Endpoint {
    host: String,
    port: u16,
}
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Candidate {
    profile: String,
    bssid: Option<String>,
    #[serde(default)]
    lan: Vec<Endpoint>,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            interface: String::new(),
            dry_run: true,
            log_level: "info".into(),
            monitor_interval_secs: 30,
            failures: 3,
            retry_interval_secs: 300,
            connect_timeout_secs: 60,
            check_timeout_secs: 3,
            verify_interval_secs: 5,
            verify_attempts: 3,
            restart_enabled: true,
            restart_interval_secs: 900,
            dns_enabled: true,
            dns_names: vec!["example.com".into()],
            internet: vec![
                Endpoint {
                    host: "1.1.1.1".into(),
                    port: 443,
                },
                Endpoint {
                    host: "8.8.8.8".into(),
                    port: 443,
                },
            ],
            lan: vec![],
            candidates: vec![],
        }
    }
}
impl Config {
    fn validate(&self) -> Result<()> {
        if !["info", "error"].contains(&self.log_level.as_str()) {
            bail!("log_level must be info or error");
        }
        if self.interface.is_empty()
            || self.interface.as_bytes().contains(&0)
            || self.interface.len() >= libc::IFNAMSIZ
        {
            bail!("invalid interface");
        }
        if self.candidates.is_empty() || self.internet.is_empty() {
            bail!("at least one candidate and internet endpoint are required");
        }
        if self.dns_enabled && self.dns_names.is_empty() {
            bail!("dns_names cannot be empty when DNS monitoring is enabled");
        }
        if [
            self.monitor_interval_secs,
            self.retry_interval_secs,
            self.connect_timeout_secs,
            self.check_timeout_secs,
            self.verify_interval_secs,
            self.restart_interval_secs,
        ]
        .contains(&0)
            || self.failures == 0
            || self.verify_attempts == 0
        {
            bail!("intervals, timeouts and counts must be positive");
        }
        let mut seen = HashSet::new();
        for c in &self.candidates {
            if c.profile.trim().is_empty() || (c.lan.is_empty() && self.lan.is_empty()) {
                bail!("each candidate requires a profile and LAN endpoints");
            }
            if let Some(b) = &c.bssid {
                if b.len() != 17
                    || !b
                        .split(':')
                        .all(|p| p.len() == 2 && p.bytes().all(|v| v.is_ascii_hexdigit()))
                {
                    bail!("invalid BSSID: {b}");
                }
            }
            if !seen.insert((
                c.profile.clone(),
                c.bssid.as_ref().map(|b| b.to_ascii_lowercase()),
            )) {
                bail!("duplicate candidate");
            }
        }
        for endpoint in self
            .internet
            .iter()
            .chain(&self.lan)
            .chain(self.candidates.iter().flat_map(|c| &c.lan))
        {
            if endpoint.host.trim().is_empty() || endpoint.port == 0 {
                bail!("endpoint requires host and nonzero port");
            }
        }
        for name in &self.dns_names {
            dns_question(name)?;
        }
        Ok(())
    }
}

fn run(program: &str, args: &[&str], seconds: u64) -> Result<String> {
    let output = Command::new("timeout")
        .arg(format!("{seconds}s"))
        .arg(program)
        .args(args)
        .env("LC_ALL", "C")
        .output()
        .with_context(|| format!("could not run {program}"))?;
    if !output.status.success() {
        bail!(
            "{program} failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}
fn nm(args: &[&str], seconds: u64) -> Result<String> {
    run("nmcli", args, seconds)
}
fn active(config: &Config) -> Result<(Option<usize>, bool)> {
    let wifi = nm(&["-g", "WIFI", "radio"], 5)?;
    if wifi.trim() != "enabled" {
        return Ok((None, false));
    }
    let profile = nm(
        &[
            "--escape",
            "no",
            "-g",
            "GENERAL.CONNECTION",
            "device",
            "show",
            &config.interface,
        ],
        5,
    )?;
    let aps = nm(
        &[
            "--escape",
            "no",
            "-t",
            "-f",
            "IN-USE,BSSID",
            "device",
            "wifi",
            "list",
            "ifname",
            &config.interface,
            "--rescan",
            "no",
        ],
        10,
    )?;
    let bssid = aps.lines().find_map(|line| line.strip_prefix("*:"));
    let index = config
        .candidates
        .iter()
        .enumerate()
        .filter(|(_, c)| {
            c.profile == profile
                && c.bssid
                    .as_ref()
                    .is_none_or(|b| bssid.is_some_and(|a| a.eq_ignore_ascii_case(b)))
        })
        .min_by_key(|(_, c)| c.bssid.is_none())
        .map(|(i, _)| i);
    Ok((index, true))
}
fn dns_servers(config: &Config) -> Vec<IpAddr> {
    nm(
        &[
            "--escape",
            "no",
            "-g",
            "IP4.DNS,IP6.DNS",
            "device",
            "show",
            &config.interface,
        ],
        5,
    )
    .unwrap_or_default()
    .lines()
    .filter_map(|s| s.trim().parse().ok())
    .collect()
}
fn socket(config: &Config, addr: SocketAddr, kind: Type, protocol: Protocol) -> Result<Socket> {
    let sock = Socket::new(
        if addr.is_ipv4() {
            Domain::IPV4
        } else {
            Domain::IPV6
        },
        kind,
        Some(protocol),
    )?;
    sock.bind_device(Some(config.interface.as_bytes()))?;
    sock.set_read_timeout(Some(Duration::from_secs(config.check_timeout_secs)))?;
    sock.set_write_timeout(Some(Duration::from_secs(config.check_timeout_secs)))?;
    Ok(sock)
}
fn dns_question(name: &str) -> Result<Vec<u8>> {
    let mut q = vec![0x46, 0x39, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    let name = name.trim_end_matches('.');
    if name.is_empty() || name.len() > 253 {
        bail!("invalid DNS name");
    }
    for label in name.split('.') {
        if label.is_empty() || label.len() > 63 || !label.is_ascii() {
            bail!("invalid DNS label");
        }
        q.push(label.len() as u8);
        q.extend_from_slice(label.as_bytes());
    }
    q.extend_from_slice(&[0, 0, 1, 0, 1]);
    Ok(q)
}
fn dns_lookup(config: &Config, name: &str, servers: &[IpAddr]) -> Vec<IpAddr> {
    let servers: Vec<_> = servers.iter().map(|ip| SocketAddr::new(*ip, 53)).collect();
    dns_lookup_at(config, name, &servers)
}
fn dns_lookup_at(config: &Config, name: &str, servers: &[SocketAddr]) -> Vec<IpAddr> {
    let question = match dns_question(name) {
        Ok(q) => q,
        Err(_) => return vec![],
    };
    for server in servers {
        let addr = *server;
        let attempt = || -> Result<Vec<IpAddr>> {
            let sock = socket(config, addr, Type::DGRAM, Protocol::UDP)?;
            sock.connect(&SockAddr::from(addr))?;
            let udp: std::net::UdpSocket = sock.into();
            udp.send(&question)?;
            let mut buf = [0u8; 4096];
            let n = udp.recv(&mut buf)?;
            if n < 12
                || buf[..2] != question[..2]
                || buf[2] & 0x80 == 0
                || buf[3] & 0x0f != 0
                || buf[2] & 0x02 != 0
            {
                bail!("invalid DNS response");
            }
            let mut pos = question.len();
            let count = u16::from_be_bytes([buf[6], buf[7]]) as usize;
            let mut result = Vec::new();
            for _ in 0..count {
                loop {
                    if pos >= n {
                        bail!("truncated DNS name");
                    }
                    let len = buf[pos] as usize;
                    pos += 1;
                    if len == 0 {
                        break;
                    }
                    if len & 0xc0 == 0xc0 {
                        pos += 1;
                        break;
                    }
                    if len & 0xc0 != 0 {
                        bail!("invalid DNS name");
                    }
                    pos += len;
                }
                if pos + 10 > n {
                    bail!("truncated DNS record");
                }
                let typ = u16::from_be_bytes([buf[pos], buf[pos + 1]]);
                let class = u16::from_be_bytes([buf[pos + 2], buf[pos + 3]]);
                let len = u16::from_be_bytes([buf[pos + 8], buf[pos + 9]]) as usize;
                pos += 10;
                if pos + len > n {
                    bail!("truncated DNS data");
                }
                if typ == 1 && class == 1 && len == 4 {
                    result.push(IpAddr::V4(Ipv4Addr::new(
                        buf[pos],
                        buf[pos + 1],
                        buf[pos + 2],
                        buf[pos + 3],
                    )));
                }
                pos += len;
            }
            Ok(result)
        };
        if let Ok(ips) = attempt() {
            if !ips.is_empty() {
                return ips;
            }
        }
    }
    vec![]
}
fn reachable(config: &Config, endpoints: &[Endpoint], servers: &[IpAddr]) -> bool {
    endpoints.iter().any(|e| {
        let ips = e
            .host
            .parse()
            .map(|ip| vec![ip])
            .unwrap_or_else(|_| dns_lookup(config, &e.host, servers));
        ips.into_iter().any(|ip| {
            let addr = SocketAddr::new(ip, e.port);
            socket(config, addr, Type::STREAM, Protocol::TCP)
                .and_then(|s| {
                    s.connect_timeout(
                        &SockAddr::from(addr),
                        Duration::from_secs(config.check_timeout_secs),
                    )
                    .map_err(Into::into)
                })
                .is_ok()
        })
    })
}
#[derive(Clone, Copy, Debug, Default)]
struct Health {
    lan: bool,
    internet: bool,
    dns: bool,
}
impl Health {
    fn all(self) -> bool {
        self.lan && self.internet && self.dns
    }
    fn rank(self) -> u8 {
        if self.all() {
            3
        } else if self.lan {
            2
        } else if self.internet {
            1
        } else {
            0
        }
    }
}
fn check(config: &Config, candidate: usize) -> Health {
    let servers = dns_servers(config);
    let c = &config.candidates[candidate];
    let lan = if c.lan.is_empty() {
        &config.lan
    } else {
        &c.lan
    };
    let health = Health {
        lan: reachable(config, lan, &servers),
        internet: reachable(config, &config.internet, &servers),
        dns: !config.dns_enabled
            || config
                .dns_names
                .iter()
                .any(|n| !dns_lookup(config, n, &servers).is_empty()),
    };
    if config.log_level == "info" {
        eprintln!(
            "health profile={:?} bssid={:?}: lan={} internet={} dns={}",
            c.profile, c.bssid, health.lan, health.internet, health.dns
        );
    }
    health
}
fn activate(config: &Config, index: usize) -> Result<()> {
    let c = &config.candidates[index];
    let mut args = vec![
        "connection",
        "up",
        "id",
        &c.profile,
        "ifname",
        &config.interface,
    ];
    if let Some(b) = &c.bssid {
        args.extend(["ap", b]);
    }
    nm(&args, config.connect_timeout_secs)?;
    let selected = active(config)?.0;
    if !selected.is_some_and(|i| {
        config.candidates[i].profile == c.profile && (c.bssid.is_none() || Some(i) == Some(index))
    }) {
        bail!("active connection does not match candidate");
    }
    Ok(())
}
fn restart_network_manager(
    config: &Config,
    preferred: Option<usize>,
    last_restart: &mut Option<Instant>,
) {
    *last_restart = Some(Instant::now());
    eprintln!("restarting NetworkManager");
    if let Err(e) = run("systemctl", &["restart", "NetworkManager"], 60) {
        eprintln!("restart failed: {e:#}");
        return;
    }

    // NetworkManager may return before the Wi-Fi device has reappeared.
    for attempt in 0..6 {
        match active(config) {
            Ok((_, false)) => {
                eprintln!("Wi-Fi disabled after restart; leaving it disabled");
                return;
            }
            Ok((Some(_), true)) => return,
            Ok((None, true)) => {
                let candidates = preferred
                    .into_iter()
                    .chain((0..config.candidates.len()).filter(|i| Some(*i) != preferred));
                for index in candidates {
                    match active(config) {
                        Ok((_, false)) => return,
                        Ok((Some(_), true)) => return,
                        Ok((None, true)) => {}
                        Err(e) => {
                            eprintln!("cannot inspect Wi-Fi before reconnecting: {e:#}");
                            return;
                        }
                    }
                    match activate(config, index) {
                        Ok(()) => {
                            eprintln!(
                                "reconnected a configured candidate after NetworkManager restart"
                            );
                            return;
                        }
                        Err(e) => eprintln!("reconnection after restart failed: {e:#}"),
                    }
                }
                return;
            }
            Err(e) => {
                if attempt == 5 {
                    eprintln!("cannot inspect Wi-Fi after restart: {e:#}");
                } else {
                    thread::sleep(Duration::from_secs(2));
                }
            }
        }
    }
}

fn recovery(
    config: &Config,
    current: Option<(usize, Health)>,
    last_restart: &mut Option<Instant>,
) -> bool {
    let mut best = current.map(|(i, h)| (i, h.rank()));
    for index in 0..config.candidates.len() {
        if current.map(|(i, _)| i) == Some(index) {
            continue;
        }
        if config.log_level == "info" {
            eprintln!("trying candidate {:?}", config.candidates[index]);
        }
        if let Err(e) = activate(config, index) {
            eprintln!("activation failed: {e:#}");
            continue;
        }
        let mut h = Health::default();
        for attempt in 0..config.verify_attempts {
            h = check(config, index);
            if h.all() {
                break;
            }
            if attempt + 1 < config.verify_attempts {
                thread::sleep(Duration::from_secs(config.verify_interval_secs));
            }
        }
        if best.is_none_or(|(i, rank)| h.rank() > rank || (h.rank() == rank && index < i)) {
            best = Some((index, h.rank()));
        }
        if h.all() {
            return false;
        }
    }
    if let Some((index, _)) = best {
        if active(config).ok().and_then(|v| v.0) != Some(index) {
            if let Err(e) = activate(config, index) {
                eprintln!("restore failed: {e:#}");
            }
        }
    }
    let no_network = best.is_none_or(|(_, rank)| rank == 0);
    if no_network
        && config.restart_enabled
        && last_restart
            .is_none_or(|t| t.elapsed() >= Duration::from_secs(config.restart_interval_secs))
    {
        restart_network_manager(config, best.map(|(i, _)| i), last_restart);
        return true;
    }
    false
}
fn monitor(config: Config) -> Result<()> {
    let mut counts = [0u32; 3];
    let mut last_search: Option<Instant> = None;
    let mut last_restart = None;
    let mut wifi_was_enabled = false;
    let mut manager_failures = 0u32;
    loop {
        match active(&config) {
            Ok((_, false)) => {
                wifi_was_enabled = false;
                manager_failures = 0;
                counts = [0; 3];
                if config.log_level == "info" {
                    eprintln!("Wi-Fi disabled; observing only");
                }
            }
            Ok((current, true)) => {
                wifi_was_enabled = true;
                manager_failures = 0;
                let health = current.map(|i| check(&config, i));
                let checks = health
                    .map(|h| [h.lan, h.internet, h.dns])
                    .unwrap_or([false; 3]);
                for (count, ok) in counts.iter_mut().zip(checks) {
                    *count = if ok { 0 } else { count.saturating_add(1) };
                }
                let due = counts.iter().any(|n| *n >= config.failures)
                    && last_search.is_none_or(|t| {
                        t.elapsed() >= Duration::from_secs(config.retry_interval_secs)
                    });
                if due {
                    last_search = Some(Instant::now());
                    if config.dry_run {
                        eprintln!("dry-run: would try configured candidates and possibly restart NetworkManager");
                    } else if recovery(&config, current.zip(health), &mut last_restart) {
                        last_search = None;
                    }
                }
            }
            Err(e) => {
                eprintln!("cannot inspect NetworkManager: {e:#}");
                manager_failures = manager_failures.saturating_add(1);
                if wifi_was_enabled
                    && manager_failures >= config.failures
                    && config.restart_enabled
                    && last_restart.is_none_or(|t| {
                        t.elapsed() >= Duration::from_secs(config.restart_interval_secs)
                    })
                {
                    if config.dry_run {
                        last_restart = Some(Instant::now());
                        eprintln!("dry-run: would restart unresponsive NetworkManager");
                    } else {
                        restart_network_manager(&config, None, &mut last_restart);
                        last_search = None;
                    }
                }
            }
        }
        thread::sleep(Duration::from_secs(config.monitor_interval_secs));
    }
}
fn main() -> ExitCode {
    let args: Vec<_> = env::args().collect();
    if args.len() != 2 || args[1] == "--help" {
        eprintln!("Usage: wifi-connection-controller CONFIG.toml");
        return if args.len() == 2 {
            ExitCode::SUCCESS
        } else {
            ExitCode::from(2)
        };
    }
    let config = fs::read_to_string(&args[1])
        .with_context(|| format!("cannot read {}", args[1]))
        .and_then(|s| toml::from_str::<Config>(&s).context("invalid TOML"))
        .and_then(|c| {
            c.validate()?;
            Ok(c)
        });
    match config {
        Ok(c) => match monitor(c) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("{e:#}");
                ExitCode::FAILURE
            }
        },
        Err(e) => {
            eprintln!("configuration error: {e:#}");
            ExitCode::from(2)
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ranking_prefers_lan_then_internet() {
        assert!(
            Health {
                lan: true,
                internet: false,
                dns: false
            }
            .rank()
                > Health {
                    lan: false,
                    internet: true,
                    dns: true
                }
                .rank()
        );
        assert_eq!(
            Health {
                lan: true,
                internet: true,
                dns: true
            }
            .rank(),
            3
        );
    }
    #[test]
    fn validation_requires_lan_and_valid_bssid() {
        let mut c = Config::default();
        c.interface = "wlan0".into();
        c.candidates.push(Candidate {
            profile: "wifi".into(),
            bssid: Some("wrong".into()),
            lan: vec![],
        });
        assert!(c.validate().is_err());
        c.lan.push(Endpoint {
            host: "192.0.2.1".into(),
            port: 80,
        });
        assert!(c.validate().is_err());
        c.candidates[0].bssid = Some("02:00:00:00:00:01".into());
        assert!(c.validate().is_ok());
    }
    #[test]
    fn dns_question_rejects_bad_names() {
        assert!(dns_question("example.com").is_ok());
        assert!(dns_question("a..b").is_err());
    }

    #[test]
    fn dns_lookup_distinguishes_answers_from_nxdomain() {
        let server = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        server
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let address = server.local_addr().unwrap();
        let handle = thread::spawn(move || {
            for success in [true, false] {
                let mut data = [0u8; 512];
                let (length, peer) = server.recv_from(&mut data).unwrap();
                let mut reply = data[..length].to_vec();
                reply[2] = 0x81;
                reply[3] = if success { 0x80 } else { 0x83 };
                if success {
                    reply[7] = 1;
                    reply.extend_from_slice(&[
                        0xc0, 0x0c, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 192, 0, 2, 1,
                    ]);
                }
                server.send_to(&reply, peer).unwrap();
            }
        });
        let config = Config {
            interface: "lo".into(),
            check_timeout_secs: 1,
            ..Config::default()
        };
        assert_eq!(
            dns_lookup_at(&config, "example.com", &[address]),
            vec!["192.0.2.1".parse::<IpAddr>().unwrap()]
        );
        assert!(dns_lookup_at(&config, "missing.example", &[address]).is_empty());
        handle.join().unwrap();
    }
}
