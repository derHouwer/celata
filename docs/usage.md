# Using Celata

The first steps are in the [README](../README.md#first-steps). This page lists what Celata does and how the window,
the tray icon and the service behave.

## Features

- See at a glance whether the VPN is connected, to which location, for how long, and with which addresses
- Connect and disconnect with one button
- See the state in colour, at the main button and with an icon in the system tray: blue when not connected,
  green when connected, red when the internet is blocked
- Choose a location by country and city, with search and a "Free only" filter; countries with several
  locations are folded and open with an arrow; a separate tab lists streaming servers
- "Best location" (marked with the Celata logo) is preselected: it connects to the nearest location by the
  time zone of your computer, or by the country of the system language if the time zone has no place. Nothing
  leaves your computer to find it
- Mark favorite locations with a star: they stand at the top of the list and in "Favorite locations" on the
  overview
- Celata starts the hide.me service itself when it is not running; it never connects on its own
- Switch to another location while connected; the internet stays blocked in between instead of unprotected
- Block the internet on purpose and lift the block again
- A menu at the icon in the system tray (right click): the state, connect and disconnect, "Connect to best
  location", block or unblock the internet, your favorites and all locations sorted by continent, "About Celata"
  and "Quit". A left click brings the window to the front
- Desktop notifications when the connection changes while the window is not in front (can be switched off)
- Hide the window in the system tray with a button, without an entry in the task bar; optionally closing does
  the same, and Celata optionally starts hidden at login without connecting
- Starting Celata a second time brings the running window to the front instead of opening another one
- `celata --unblock` lifts a block from a terminal, without the window
- An optional check for new versions, off by default (see [Privacy of the version check](#privacy-of-the-version-check))
- Change the settings of the hide.me service: split tunneling, DNS, connection and advanced values
- A hint when DNS requests can bypass the VPN on your system
- English and German, switchable without a restart
- A light and a dark appearance: the button at the right end of the top bar (a moon or a sun) switches at once, and Celata remembers the choice; it starts light
- Runs without administrator rights

## Closing the window

Closing the window while connected asks whether to disconnect; the VPN can run on without the window. While the
internet is blocked, Celata offers "Unblock internet", "Keep blocked and close" and "Cancel".

## The icon in the system tray

A left click brings the window to the front, a right click opens a menu (✓ marks the connected location).
"Hide to system tray", the button left of the moon or sun, removes the window and its entry in the task bar;
the open window and one minimized in the title bar keep that entry. With "Keep running after closing"
(Settings → Application), closing hides the window the same way; quit from the menu. Without a system tray there
is no button, and closing always quits Celata. "Start at login" starts Celata hidden this way and never connects
by itself; without the icon after 30 seconds, the window appears.

## In a terminal

`celata --help` lists the options: `--version` and `--unblock`.

## The service

You do not need to start the service yourself. The package brings a rule for polkit that lets members of the
group `celata` start this one service without a password, in a session directly at this computer. Celata starts
the service when it is not running: at every start of Celata, and when you connect after the service was
stopped. The service only waits for Celata; Celata never connects on its own.

If the service should start with the computer instead, enable it once:

```bash
sudo systemctl enable --now celata-hide.me.service
```

Then the control socket is reachable for the group `celata` all the time, not only while you use Celata;
see [SECURITY.md](../SECURITY.md). To undo it:

```bash
sudo systemctl disable --now celata-hide.me.service
```

Without the rule (for example in a session over the network), Celata shows the button "Start service", which
asks for the administrator password. You can also start the service by hand:
`sudo systemctl start celata-hide.me.service`.

## Privacy of the version check

"Check for new versions" (Settings → Application) is off by default. When you switch it on, Celata asks
GitHub at start and once a day which release of Celata is the newest, at
`https://api.github.com/repos/derHouwer/celata/releases/latest`. Without VPN, GitHub sees your public address
and that you use Celata. Celata never checks while the internet is blocked, never downloads or installs
anything, and only shows a hint with a link to the releases page.

## DNS leaks

On systems that resolve names through systemd-resolved (Ubuntu and Fedora do so by default), name lookups
can travel past the VPN while you are connected. Celata shows a hint in the overview when it recognizes
such a system. How to check your own system and what you can do about it is described in
[DNS leaks](dns-leak.md).
