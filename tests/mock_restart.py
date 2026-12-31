"""Exercise post-restart reconnection without touching NetworkManager."""
import os
from pathlib import Path
import subprocess
import tempfile
import time

ROOT = Path(__file__).resolve().parent.parent


def run_scenario(disable_after_restart):
    with tempfile.TemporaryDirectory() as directory:
        directory = Path(directory)
        state = directory / "state"
        radio = directory / "radio"
        actions = directory / "actions"
        state.write_text("first")
        radio.write_text("enabled")
        actions.write_text("")
        nmcli = directory / "nmcli"
        nmcli.write_text('''#!/bin/sh
case "$*" in
  *radio*) cat "$TEST_RADIO" ;;
  *GENERAL.CONNECTION*) cat "$TEST_STATE" ;;
  *"wifi list"*) echo '*:02:00:00:00:00:01' ;;
  *IP4.DNS*) : ;;
  *"connection up"*) echo activate >> "$TEST_ACTIONS"; printf '%s' "$4" > "$TEST_STATE" ;;
  *) exit 1 ;;
esac
''')
        nmcli.chmod(0o755)
        systemctl = directory / "systemctl"
        systemctl.write_text('''#!/bin/sh
echo restart >> "$TEST_ACTIONS"
printf '%s' -- > "$TEST_STATE"
if [ "$TEST_DISABLE" = yes ]; then printf '%s' disabled > "$TEST_RADIO"; fi
''')
        systemctl.chmod(0o755)
        config = directory / "config.toml"
        config.write_text('''interface = "lo"
dry_run = false
dns_enabled = false
monitor_interval_secs = 1
failures = 1
retry_interval_secs = 60
check_timeout_secs = 1
restart_interval_secs = 60
[[internet]]
host = "127.0.0.1"
port = 1
[[lan]]
host = "127.0.0.1"
port = 1
[[candidates]]
profile = "first"
''')
        env = os.environ.copy()
        env.update(PATH=f"{directory}:{env['PATH']}", TEST_STATE=str(state),
                   TEST_RADIO=str(radio), TEST_ACTIONS=str(actions),
                   TEST_DISABLE="yes" if disable_after_restart else "no")
        proc = subprocess.Popen([str(ROOT / "target/debug/wifi-connection-controller"), str(config)],
                                env=env, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True)
        try:
            for _ in range(100):
                activity = actions.read_text()
                if "restart" in activity and (disable_after_restart or "activate" in activity):
                    break
                time.sleep(0.1)
        finally:
            proc.terminate()
            _, output = proc.communicate(timeout=5)
        activity = actions.read_text()
        assert "restart" in activity, (activity, output)
        if disable_after_restart:
            assert "activate" not in activity, (activity, output)
            assert "Wi-Fi disabled after restart" in output, output
        else:
            assert "activate" in activity and state.read_text() == "first", (activity, output)
            assert "reconnected a configured candidate" in output, output


run_scenario(False)
run_scenario(True)
print("PASS: reconnect after NetworkManager restart; do not reconnect when Wi-Fi is disabled")
