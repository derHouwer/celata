# Known limitations

- **Filters are hidden.** Version 0.9.14 of the hide.me client cannot apply its filters (ads, trackers,
  malware and so on) in service mode. Celata hides them until a newer client fixes this.
- **A block Celata cannot see.** Celata recognizes a blocked internet connection by reading the routing
  table with `ip`. If that fails, Celata treats the internet as free and shows no warning.
- **A wrong location in a rare case.** If you connect while the internet is blocked and the name of the new
  server cannot be resolved, the hide.me client silently connects to the previous server, and Celata shows
  the new name. Your traffic goes through the VPN either way.
- **The group `celata`.** Every program running under the account of a member of the group `celata` can
  control the hide.me service, read its configuration, including the Access-Token, and make the service
  overwrite files in `/etc`. See [SECURITY.md](../SECURITY.md).
- **X11 is untested.** Celata starts in an X11 session, but nothing beyond that has been checked. The tray
  menu and notifications were checked with version 0.9.0 as an X11 window under XWayland in a Wayland session,
  not in a real X11 session. The way the window comes to the front since 0.9.1 has not been checked there.
- **Check marks in the tray menu.** The connected location carries the check mark of your desktop. A continent
  is a submenu and cannot carry one, so its name keeps the sign ✓ in front. Other desktops may draw the check
  mark differently or not at all; then only the continent is marked.
- **The tray menu and notifications can be read** by every program of your session, including your favorites.
  They never contain server names or addresses.
- **A window opened anew.** Under Wayland a program cannot raise its own window. To bring a covered or
  minimized window to the front, Celata closes and opens it again; the desktop may place it elsewhere, and
  tiling, "keep above" and the assignment to a virtual desktop are lost.
- **The response time is a snapshot.** It is the value of three small requests, shown for a single location. There
  is none for "Best location" and "Automatic", and while connected only for the location you are connected to.
  Some locations do not answer the request ("No answer") although connecting works.
- **Limited testing.** See [Status and tested systems](status.md).
- **The DNS hint is a hint.** It does not measure a leak and does not recognize every setup. No hint does
  not mean that your lookups are safe.
- **Going back to 0.8.1.** Version 0.8.1 does not know the newer entries of the settings file. If you install
  0.8.1 again, it reads the file, and the next time it saves, your favorite locations and the newer switches
  (notifications, "Keep running after closing", "Check for new versions", the appearance) are gone.
- **No automatic updates.** Celata is not in a package repository yet. To learn about new versions, including
  security fixes, watch this repository: "Watch" → "Custom" → "Releases", or switch on "Check for new
  versions" in the settings.
- **Dialogs and the tab key.** While a dialog is open, the tab key also reaches buttons behind it.
