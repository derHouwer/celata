# Troubleshooting

**Start with the check.** `bash celata-setup.sh --check` shows what is in place and what is missing: the
system, the hide.me client and its Access-Token, the package, the service file, the group and the rule for
polkit. It changes nothing.

**"Service unavailable"**
The service is not running. Celata starts it as soon as you connect. If Celata cannot start it, the status card
says why (see the next entries); you can always start it by hand with
`sudo systemctl start celata-hide.me.service`.

**"Service could not be started"**
Celata may not start the service without a password in this session: the rule for polkit is missing, or you are
not logged in directly at this computer. Click "Start service" to start it with the administrator password. To
fix it permanently, run the command the status card shows under "Fix permanently" once in a terminal; see
[Manual setup](manual-setup.md), step 4. This is also the step for a setup by hand that was made
for version 0.8.1 (see [Updating from 0.8.1](updating.md#updating-from-081)).

**"Service not set up"**
The service unit `celata-hide.me.service` is missing. Install the Celata package, or follow
[Manual setup](manual-setup.md).

**"Service does not start"**
The service was started but stopped again right away. Look at its state and last messages:

```bash
systemctl status celata-hide.me.service
```

`status=200/CHDIR` or `status=203/EXEC` means that the hide.me client is not where the service expects it
(`/opt/hide.me` in the Debian, Ubuntu and Fedora packages; `/usr/bin/hide.me` and `/etc/hide.me` in the
Arch package). A missing Access-Token of the client also stops it. After fixing the cause, connect again in
Celata, or run `sudo systemctl restart celata-hide.me.service`.

**The client is in `/opt/hide.me` on Arch Linux** (or anywhere else than the package expects)
Run `bash celata-setup.sh`. It finds the client and adds the drop-in file for the service for you. By hand,
run `sudo systemctl edit celata-hide.me.service`, enter the following lines (with the place of your client),
save, and start the service again:

```ini
[Service]
WorkingDirectory=/opt/hide.me
ExecStart=
ExecStart=/opt/hide.me/hide.me --caddr /run/hide.me/control.sock service
ReadWritePaths=
ReadWritePaths=/opt/hide.me /etc -/run/systemd/resolve
```

**After a restart the internet is blocked**
Celata restores a connection after login ([Protection after a restart](usage.md#protection-after-a-restart)).
The status card names the reason: no network within 60 seconds, "Best location" has no stored server list, the
last location is gone, or the service refused the connection (for example an expired subscription). Choose
"Try again" or "Choose another location", or lift the block: "Unblock internet" in the window, or in a terminal
`celata --unblock`; if Celata does not start, `sudo systemctl stop celata-hide.me.service` lifts it too. At a WiFi
with a login page, lift the block first, log in, then connect. To end the restoring for good, switch off
"Start at login" or the kill switch, or disconnect.

**"No permission"**
Your account is not in the group `celata`, or you have not logged in again since you added it. Check with
`id -nG`; the list must contain `celata`.

**The window does not appear**
Start `celata` in a terminal and read the message. "Celata needs a graphical session" means that neither a
Wayland nor an X11 session was found.

**Celata warns about the version of the hide.me client**
Celata 0.10.0 is tested with version 0.9.14 only. With another version, settings may be ignored silently.

**The service log**

```bash
sudo journalctl -u celata-hide.me.service
```

Without `sudo`, many systems show an ordinary user no entries of system services. The log can contain
addresses and connection data. Remove them before you share it.
