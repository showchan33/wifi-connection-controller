import os, pathlib, socket, subprocess, tempfile, threading, time
root = pathlib.Path(__file__).resolve().parent.parent
with tempfile.TemporaryDirectory() as tmp:
    d = pathlib.Path(tmp)
    state = d / 'state'; state.write_text('first')
    log = d / 'commands'
    nm = d / 'nmcli'
    nm.write_text('''#!/bin/sh
printf '%s\\n' "$*" >> "$TEST_LOG"
case "$*" in
  *"radio"*) echo enabled ;;
  *"GENERAL.CONNECTION"*) cat "$TEST_STATE" ;;
  *"wifi list"*) echo '*:02:00:00:00:00:01' ;;
  *"IP4.DNS"*) : ;;
  *"connection up"*) printf '%s' "$4" > "$TEST_STATE" ;;
  *) exit 1 ;;
esac
''')
    nm.chmod(0o755)
    server = socket.socket(); server.bind(('127.0.0.1', 0)); server.listen(); server.settimeout(.2)
    port = server.getsockname()[1]
    closed = socket.socket(); closed.bind(('127.0.0.1', 0)); closed_port = closed.getsockname()[1]; closed.close()
    running = True
    def accept():
        while running:
            try: conn, _ = server.accept(); conn.close()
            except TimeoutError: pass
    t = threading.Thread(target=accept); t.start()
    config = d / 'config.toml'
    config.write_text(f'''interface = "lo"
dry_run = false
dns_enabled = false
monitor_interval_secs = 1
failures = 1
verify_attempts = 1
check_timeout_secs = 1
[[internet]]
host = "127.0.0.1"
port = {port}
[[candidates]]
profile = "first"
lan = [{{host = "127.0.0.1", port = {closed_port}}}]
[[candidates]]
profile = "second"
lan = [{{host = "127.0.0.1", port = {port}}}]
''')
    env = os.environ.copy(); env.update(PATH=f'{tmp}:' + env['PATH'], TEST_STATE=str(state), TEST_LOG=str(log))
    proc = subprocess.Popen([str(root / 'target/debug/wifi-connection-controller'), str(config)], env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    try:
        for _ in range(40):
            if state.read_text() == 'second': break
            time.sleep(.1)
        assert state.read_text() == 'second', f"candidate was not activated: {log.read_text()}"
        time.sleep(.5)
    finally:
        proc.terminate(); out, err = proc.communicate(timeout=5); running = False; t.join(); server.close()
    assert 'lan=false internet=true dns=true' in err, err
    assert 'lan=true internet=true dns=true' in err, err
    assert 'connection up id second ifname lo' in log.read_text(), log.read_text()
    print('mock NetworkManager: degraded first candidate switched to healthy second candidate')
