# Status and tested systems

## Status

Version 0.9.1 is the third public version, after 0.8.1 and 0.9.0. It adds the button "Hide to system tray",
offers to unblock the internet while closing, and brings a covered window to the front; see the
[changelog](../CHANGELOG.md). If you use 0.8.1, see [Updating from 0.8.1](updating.md#updating-from-081).

- Version 0.8.1 has been through a structured self-review of all hand-written code; the changes of version 0.9.0
  and of version 0.9.1 have each been through a security review of their own, all with automated tools and an AI
  assistant.
- Celata has been used day to day on one system only (Fedora 44 family with KDE Plasma on Wayland). On the
  other systems it has been built, installed and started, but not used with a real VPN connection. See
  [Tested on](#tested-on).

Celata comes with ABSOLUTELY NO WARRANTY, to the extent permitted by applicable law. See [LICENSE](../LICENSE).

## Tested on

| System | Built | Installed | Started | Used day to day |
|---|---|---|---|---|
| Fedora 44 | yes | yes | yes (Wayland) | yes (Nobara 44, KDE Plasma) |
| Fedora 45 | yes | yes | yes (Wayland) | no |
| Debian 13 | yes | yes | yes (Wayland) | no |
| Ubuntu 24.04 LTS | yes | yes | yes (Wayland) | no |
| Ubuntu 26.04 LTS | yes | yes | yes (Wayland) | no |
| Ubuntu 26.10 | yes | yes | yes (Wayland) | no |
| Linux Mint 22 | – (uses the Ubuntu 24.04 package) | yes¹ | yes¹ (Wayland) | no |
| Arch Linux | yes | yes | yes (Wayland) | no |

"Installed" and "Started" mean: the package was installed in a fresh container of that system and the
window appeared with text and icons. No connection was made there. GNOME as a desktop has not been tested.

¹ In a container image of Ubuntu 24.04 with the Linux Mint 22 package sources and the `os-release` file of
Linux Mint 22, not on a full Mint installation.

The setup script (see [Install](../README.md#install)) was run in a fresh container of each of these systems, with a
placeholder in place of the hide.me client. Derivatives of these systems (for example Pop!_OS, Zorin OS,
Manjaro) can be set up with the script, but they are not tested.

Updating from 0.8.1 to 0.9.0 was tested in a fresh container of Ubuntu 24.04, Fedora 44 and Arch Linux, both with the
package manager and with the setup script: the settings file of 0.8.1, the group `celata` and a running service
(with a placeholder in place of the hide.me client) stayed as they were, and the rule for polkit came with the
package. A setup by hand was updated in a container of Fedora 44 with the command in
[Updating from 0.8.1](updating.md#updating-from-081).
