# Celata

Celata is a graphical interface for the hide.me VPN command-line client on Linux.

![The overview of Celata while connected](docs/images/overview.png)

**Unofficial. Not affiliated with, endorsed by, or supported by hide.me.**
Celata is only the graphical interface; the VPN itself is the hide.me command-line client, which you
install separately. Celata comes with ABSOLUTELY NO WARRANTY, to the extent permitted by applicable law.
See [LICENSE](LICENSE).

## Internet blocked? Emergency exit

If the VPN fails, or if you block the internet yourself, the kill switch lets nothing through until the block
is lifted. Read this before you need it, because you cannot look it up without internet.

**In Celata:** move the mouse onto the red field at the right end of the main button. The whole button
turns red and reads "Unblock internet". Click it and confirm.

**Without the window:** right-click the Celata icon in the system tray and choose "Unblock internet", or run
this in a terminal (no administrator rights needed while the service runs):

```bash
celata --unblock
```

**If Celata does not react or is not running**, stop the service in a terminal. This ends the connection
and removes the block:

```bash
sudo systemctl stop celata-hide.me.service
```

## Features

- State, location, duration and addresses at a glance; connect, switch and disconnect with one button
- Locations by country and city with search, favorites, "Best location" and streaming servers
- Block the internet on purpose and lift the block again
- An icon in the system tray with a menu; the window can be hidden there
- Settings of the hide.me service, and a hint when DNS requests can bypass the VPN
- English and German, light and dark; runs without administrator rights

All features, the tray menu and the settings of Celata itself: [Using Celata](docs/usage.md).

| Locations | Settings |
|---|---|
| ![The list of locations](docs/images/locations.png) | ![The settings](docs/images/settings.png) |

## Requirements

- Linux on x86_64 with systemd, one of: Fedora 44 or 45, Debian 13, Ubuntu 24.04 or newer, Linux Mint 22,
  Arch Linux (others: [manual setup](docs/manual-setup.md))
- A Wayland session. X11 is enabled but untested; use it at your own risk.
- A hide.me account
- The [hide.me command-line client](https://github.com/eventure/hide.client.linux), version 0.9.14, installed
  and provided with an Access-Token as described in its README. Celata does not include the client. Celata
  0.9.1 is tested with this version only and warns if the service reports another one.

Celata has been used day to day on one system only; on the others it has been installed and started, but not
used with a real VPN connection. See [Status and tested systems](docs/status.md).

## Install

Use the setup script, which does the steps for you, or install the package of your system yourself.

### With the setup script

Download `celata-setup.sh` and `SHA256SUMS` from the
[releases page](https://github.com/derHouwer/celata/releases) into one directory. Check the download first:

```bash
sha256sum -c SHA256SUMS --ignore-missing
```

Every file you downloaded must be reported as `OK` (what the checksums do and do not prove is explained in
[SECURITY.md](SECURITY.md)). Then run the script:

```bash
bash celata-setup.sh
```

The script shows a plan and asks before it changes anything. It installs the Celata package of the same
version, checked against `SHA256SUMS`, and adds you to the group `celata`. It never installs the hide.me
client, never changes DNS settings, never starts the service and never connects.

- `--check` shows what is in place and what is missing; `--dry-run` shows what would be done. Both change
  nothing.
- If your user may not use `sudo` (a default Debian installation, for example), open a root shell with
  `su -` and run `bash /path/to/celata-setup.sh --user <name>` there, with your user name.

### With a package by hand

Download the file for your system and `SHA256SUMS` as above and check them. Installing a package never starts
the service, never connects, and adds no user to any group.

```bash
sudo apt install ./celata_0.9.1-1_amd64.deb     # Debian 13, Ubuntu 24.04 or newer, Linux Mint 22
sudo dnf install ./celata-0.9.1-1.x86_64.rpm    # Fedora 44 and 45 (one package for both)
```

`dnf` warns that it skipped the OpenPGP checks. That is expected: the package is not signed, which is why the
check with `SHA256SUMS` above matters.

**Arch Linux:** download `PKGBUILD` and `celata.install` into an empty directory and run `makepkg -si` there; it
downloads the source code and verifies its checksums. The package expects the hide.me client from the AUR
package `hide-client`; for a client in `/opt/hide.me` see [Troubleshooting](docs/troubleshooting.md).

### Other systems

See [docs/manual-setup.md](docs/manual-setup.md).

## Set up after installing

The setup script does this for you; this section is for installing a package by hand.

Only members of the group `celata` may control the service. Add yourself, then **log out and back in
once**; the group applies only to new sessions.

```bash
sudo usermod -aG celata "$USER"
```

Now start Celata from the application menu or with `celata`. It starts the hide.me service itself when needed
and never connects on its own. More: [The service](docs/usage.md#the-service).

Without `sudo`, run it in a root shell (`su -`) without the word `sudo`, with your user name instead of `"$USER"`.

## First steps

1. **Connect:** press "Connect VPN" in the overview. "Best location" is preselected; to choose a location
   yourself, open "Locations" first.
2. **Switch:** while connected, connect to another location. The internet stays blocked in between.
3. **Disconnect:** press the main button again.
4. **Block the internet:** move the mouse onto the red field at the right end of the main button and click
   "Block internet". The same field then reads "Unblock internet".

## Documentation

| Page | Content |
|---|---|
| [Using Celata](docs/usage.md) | features, closing, tray icon, command line, service, privacy of the version check |
| [Troubleshooting](docs/troubleshooting.md) | what the messages mean and what to do |
| [Known limitations](docs/known-limitations.md) | what Celata cannot do or does not see |
| [DNS leaks](docs/dns-leak.md) | how to check your system |
| [Status and tested systems](docs/status.md) | state of testing and review |
| [Updating and uninstalling](docs/updating.md) | new versions, removal |
| [Manual setup](docs/manual-setup.md) | building from source, setup without a package |
| [Packaging](docs/packaging.md), [Architecture](docs/ARCHITECTURE.md) | building the packages, layout of the code |

## Updating and uninstalling

Update by installing the new version the same way as the first time. `bash celata-setup.sh --uninstall` removes
what the script set up, after asking; it stops the service, which ends a connection and lifts a block. Removing
by hand: [Updating and uninstalling](docs/updating.md).

### Updating from 0.8.1

See [Updating from 0.8.1](docs/updating.md#updating-from-081); a setup by hand needs one command once.

## Security

Please report security problems privately, as described in [SECURITY.md](SECURITY.md). That file also
explains what the group `celata` means for the security of your system.

## Feedback

Bug reports, ideas for new features and security concerns are welcome. See
[CONTRIBUTING.md](CONTRIBUTING.md) and the [Code of Conduct](CODE_OF_CONDUCT.md).

## License and credits

Celata is free software, licensed under the GNU General Public License, version 3 only
(GPL-3.0-only). See [LICENSE](LICENSE).

- The interface is built with [Slint](https://slint.dev), used under GPL-3.0-only.
- Country flags: [flag-icons](https://github.com/lipis/flag-icons) 7.6.0, MIT.
- Icons: [Lucide](https://lucide.dev) 1.70.0, ISC. The Celata logo is an original drawing.
- All third-party components with their licenses: [THIRD-PARTY-LICENSES.md](THIRD-PARTY-LICENSES.md).

Celata contains no code, logos or graphics of hide.me. "hide.me" is the name of a product of its owner and
is used here only to say what Celata works with.

> **Documentation rule:** The README and the release notes stay short. New information goes into separate
> documents such as `docs/` unless it is essential for getting started or using Celata. With every change,
> first check whether existing content can be shortened before adding new content.

## Support

If Celata is useful to you, you can support its development on [Ko-fi](https://ko-fi.com/derhauer).
