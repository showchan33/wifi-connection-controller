# wifi-connection-controller

A Linux service that monitors a Wi-Fi connection and attempts recovery using explicitly configured NetworkManager connection profiles. The target environment is Ubuntu 22.04 with NetworkManager 1.36.6 on Raspberry Pi (aarch64). It has also been tested on a Linux x86-64 host; other environments are not verified.

This version replaces the previous command-line interface. It does not accept SSIDs or passwords as arguments: configure Wi-Fi credentials in NetworkManager before using the controller.

## How recovery works

The controller checks LAN reachability, Internet reachability, and DNS independently on the configured Wi-Fi interface. It detects a failure after a configured number of consecutive failures in any one category. By default it checks every 30 seconds and requires 3 consecutive failures. Checks and command timeouts can make a cycle longer than the configured interval.

Only configured NetworkManager profiles are used as recovery candidates. Candidates are tried in configuration order. If all checks pass, the controller keeps that connection. Otherwise, it prefers LAN reachability, then Internet reachability, then an activated Wi-Fi connection, using candidate order to break ties. A working connection is not switched merely because a higher-priority candidate becomes available. Partially recovered connections are kept while further searches are attempted at the configured interval (5 minutes by default).

By default, each connection activation can take up to 60 seconds. After activation, the controller checks connectivity up to 3 times, 5 seconds apart. These limits can be changed in the configuration.

An optional BSSID selects a specific access point for a candidate. The same profile can appear with different BSSIDs. Without a BSSID, NetworkManager chooses among access points compatible with the profile. The controller does not change NetworkManager's autoconnect settings; NetworkManager may also reconnect or switch profiles on its own.

If no candidate provides LAN or Internet access, the controller can restart NetworkManager. This is enabled by default, with a minimum interval of 15 minutes per running controller process. After a restart, it checks the Wi-Fi state and attempts to reconnect a configured candidate if needed. Restarting the controller resets this interval. If the controller starts while NetworkManager is unavailable, it cannot determine whether Wi-Fi was intentionally disabled and will not restart NetworkManager until it has observed Wi-Fi enabled. When the monitor detects Wi-Fi is disabled, it leaves it disabled and does not switch connections or restart NetworkManager.

NetworkManager restarts may interrupt other interfaces and services. Connection changes may disconnect SSH. Arrange alternative access before enabling recovery.

## Requirements

- Linux with systemd, NetworkManager, `nmcli`, and GNU `timeout`.
- Rust and Cargo 1.85 or newer for the checked-in dependency lockfile. Builds have been tested with Rust 1.86 on x86-64 and 1.101 on aarch64.
- Root privileges to bind probes to the interface and control NetworkManager. The supplied systemd service runs as root.
- Existing NetworkManager Wi-Fi profiles for the connections to use. The controller does not create profiles or store Wi-Fi passwords.

## Install and configure

From the repository directory, build the binary and install the example configuration and service:

```sh
cargo test --locked
cargo build --release --locked
sudo install -d -m 0755 /etc/wifi-connection-controller
# Preserve an existing configuration if one is already installed.
if [ ! -e /etc/wifi-connection-controller/config.toml ]; then
    sudo install -m 0644 config/config.example.toml /etc/wifi-connection-controller/config.toml
fi
sudo install -m 0755 target/release/wifi-connection-controller /usr/local/bin/wifi-connection-controller
sudo install -m 0644 systemd/wifi-connection-controller.service /etc/systemd/system/wifi-connection-controller.service
```

Edit `/etc/wifi-connection-controller/config.toml` before starting the service. In particular:

- Set `interface` to the Wi-Fi device name, and list existing profile names in `[[candidates]]` in priority order. `nmcli device status` and `nmcli connection show` list devices and profiles.
- Replace the example LAN host and port with a reachable, normally running TCP service. The example IP `192.0.2.1` is reserved for documentation and is not a usable default for your LAN. Configure a common `[[lan]]` list, or a `lan = [{ host = "...", port = 80 }]` list for each candidate that needs a different target.
- Set other intervals, timeouts, DNS names, and Internet endpoints as needed. The example and its comments document the available settings. Example profile names and BSSIDs are placeholders.

Multiple TCP endpoints may be specified for LAN or Internet; one successful connection is enough for that category. A TCP connection checks reachability to the specified port, not application-level health. The default Internet endpoints contact `1.1.1.1:443` and `8.8.8.8:443` periodically; override `[[internet]]` if these services are unsuitable.

DNS checks use the DNS servers reported by NetworkManager for the Wi-Fi device and the configured `dns_names`. Name resolution requests IPv4 A records directly over UDP, including when a TCP endpoint uses a hostname. DNS-over-TLS and names that return only IPv6 addresses are not supported by this check. All DNS and TCP probes are bound to the configured interface. When `dns_enabled = false`, DNS is not checked and the health log reports `dns=true`.

The configuration and logs may contain Wi-Fi profile names and BSSIDs. Keep real configuration and logs private. The repository ignores `config/config.toml` for local use; the systemd service reads `/etc/wifi-connection-controller/config.toml`.

## Start in monitoring mode

`dry_run = true` is the default. In this mode the controller checks the current connection and logs when it would attempt recovery, without switching connections or restarting NetworkManager. It does not test whether other candidates work.

```sh
sudo systemctl daemon-reload
sudo systemctl enable --now wifi-connection-controller.service
sudo systemctl status wifi-connection-controller.service
sudo journalctl -u wifi-connection-controller.service -f
```

Check that the current profile is recognized and that the `lan`, `internet`, and `dns` fields show the expected status. To enable automatic recovery, set `dry_run = false` in the configuration and restart the service:

```sh
sudo systemctl restart wifi-connection-controller.service
```

Configuration changes are read on service restart. Invalid or unreadable configuration causes exit status 2; the supplied service does not automatically restart for that status. Correct the file and start the service again. Other failures are restarted by systemd. `log_level` accepts `info` or `error`.

## License

This project is licensed under the GNU General Public License, version 3 or (at your option) any later version. See [LICENSE](LICENSE) for the GPL version 3 text.
