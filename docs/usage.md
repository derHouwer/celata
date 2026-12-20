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
- After you connect or switch from "Locations", the window shows the overview once the connection stands. If you
  moved to another page by then, it stays there; the list keeps its tab, search, selection and position
- "Best location" (marked with the Celata logo) is preselected: it connects to the nearest location by the
  time zone of your computer, or by the country of the system language if the time zone has no place. Nothing
  leaves your computer to find it
- Mark favorite locations with a star: they stand at the top of the list and in "Favorite locations" on the
  overview
- See how fast a location answers: the response time in milliseconds stands in the card "Location" and in the
  row of the list ([Response time](#response-time))
- Celata starts the hide.me service itself when it is not running; it connects on its own only to restore a
  connection after a restart ([Protection after a restart](#protection-after-a-restart))
- Switch to another location while connected; the internet stays blocked in between instead of unprotected
- Block the internet on purpose and lift the block again
- A menu at the icon in the system tray (right click): the state, connect and disconnect, "Connect to best
  location", block or unblock the internet, your favorites and all locations sorted by continent, "About Celata"
  and "Quit". A left click brings the window to the front
- Desktop notifications when the connection changes while the window is not in front (can be switched off)
- Hide the window in the system tray with a button, without an entry in the task bar; optionally closing does
  the same, and Celata optionally starts hidden at login (and then restores a connection, see
  [Protection after a restart](#protection-after-a-restart))
- Starting Celata a second time brings the running window to the front instead of opening another one
- `celata --unblock` lifts a block from a terminal, without the window
- An optional check for new versions, off by default (see [Privacy of the version check](#privacy-of-the-version-check))
- Change the settings of the hide.me service: split tunneling, DNS, connection and advanced values
- A hint when DNS requests can bypass the VPN on your system
- English and German, switchable without a restart
- A light and a dark appearance: the button at the right end of the top bar (a moon or a sun) switches at once, and Celata remembers the choice; it starts light
- Runs without administrator rights

## Response time

When you pick a single location in a list, Celata measures how fast it answers and shows the value in the row and
in the card "Location" of the overview, for example "24 ms". It is the time Celata needs to open a connection to
the location, so it says little about the speed of a download. Take it as a rough guide: a location on another
continent is slower than one nearby. While connected, the value belongs to the location you are connected to.

Celata measures only at a few moments, with at most three small requests each. No data is sent in them.

- Right after you pick a single location without being connected (within half a second). A quick double click
  connects instead; a measurement that has already begun ends at once when connecting starts. Picking the same location again measures it anew after ten seconds.
- Once after you connected or switched, once after the computer woke up or the service came back, and once when
  Celata starts while a connection already exists.
- When you click the location you are connected to again (at the earliest ten seconds after the last
  measurement). The connection stays as it is.
- When you open the overview, or the window comes back to the front, and the last value is older than five
  minutes. A window that only stays open measures nothing more.

Celata does not measure "Best location" and "Automatic" (the location is not known before you connect), not
while the internet is blocked, while a connection is being made or changed, or while the service is not
reachable. Without a connection the request goes to the service port of the location (432), and hide.me and your
internet provider can see it together with your public address, as they can see a connection. With a connection the request goes through the VPN to
the server you are connected to.

"No answer" means the location did not answer the small request. Connecting is still possible. A proxy between you
and the location can make the value look smaller than it is, and three requests are only a snapshot. To
connect without a measurement before, use "Best location".

## Closing the window

Closing the window while connected asks whether to disconnect; the VPN can run on without the window. While the
internet is blocked, Celata offers "Unblock internet", "Keep blocked and close" and "Cancel".

## The icon in the system tray

A left click brings the window to the front, a right click opens a menu (the connected location has a check
mark, ✓ in front of a continent marks the one that holds it).
A connection or switch started from the menu shows the overview in the window as soon as it stands, on any page;
a hidden window stays hidden.
"Hide to system tray", the button left of the moon or sun, removes the window and its entry in the task bar;
the open window and one minimized in the title bar keep that entry. With "Keep running after closing"
(Settings → Application), closing hides the window the same way and the button is not shown; quit from the menu.
Without a system tray there is no button, and closing always quits Celata. "Start at login" starts Celata hidden
this way; without the icon after 30 seconds, the window appears.

## Protection after a restart

If you were connected and did not disconnect, Celata blocks the internet when it starts after your next login and
connects again. This needs two settings: "Start at login" and the kill switch ("Kill switch"; "Internet-Sperre" in
German). While it works, the overview says "Blocking internet …", "Waiting for network …" and "Restoring
connection …"; the internet stays blocked until the VPN is up. Celata waits up to 60 seconds for a network.

- Celata remembers only the choice (a location, or "Best location") in `~/.config/celata/schutz.json`. It makes
  no request of its own, not even for the server list, before the block stands. "Best location" is worked out
  from the stored list.
- It ends when you click "Disconnect" or "Unblock internet" (in the window or the menu of the icon), run
  `celata --unblock`, or switch off "Start at login" or the kill switch.
- It does **not** end when you shut down, restart, suspend, log out, quit with "Stay connected and close" or
  "Keep blocked and close", or when Celata or the service crashes or is stopped.
- It begins when Celata starts after login. Before that, and while the service is stopped, the internet is
  open; the status card then says "The internet is not protected." The same restoring runs when the service
  comes back while Celata is running.
- If it does not work, the internet stays blocked and the status card tells why, with "Try again",
  "Choose another location" and the red area "Unblock internet". While the internet is blocked, devices in your
  local network cannot be reached either.
- After sleep Celata shows "Checking connection after sleep …" until the VPN tunnel carries traffic again
  (at most about a minute).

## In a terminal

`celata --help` lists the options: `--version` and `--unblock`.

## The service

You do not need to start the service yourself. The package brings a rule for polkit that lets members of the
group `celata` start this one service without a password, in a session directly at this computer. Celata starts
the service when it is not running: at every start of Celata, and when you connect after the service was
stopped. The service only waits for Celata; Celata connects on its own only to restore a connection
([Protection after a restart](#protection-after-a-restart)).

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

## The version

The running version stands at the bottom of the sidebar, under the connection state, on every page. With
"Check for new versions" on and a newer release found, "Update available" stands under it as a link to the
releases page. Celata downloads and installs nothing itself.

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
