# Updating and uninstalling

## Updating

Run `bash celata-setup.sh` of the new version, or download the new package and install it the
same way as the first time (see [Install](../README.md#install)). A running service keeps running and is not
restarted. If Celata is running, quit it and start it again.

## Uninstalling

**Before uninstalling**, switch off "Start at login" in the settings. Otherwise the entry
`~/.config/autostart/celata.desktop` stays behind; it does no harm, but you can remove it by hand.

**Uninstalling** with the setup script: `bash celata-setup.sh --uninstall` removes what the script set up
and names what stays. It stops the service first, which ends a connection and lifts a block.

Or remove the package yourself. Removing the package stops and disables the service, which also ends a
connection and lifts a block:

```bash
sudo apt remove celata        # Debian and Ubuntu
sudo dnf remove celata        # Fedora
sudo pacman -R celata         # Arch Linux
```

The group and your own files stay. To remove them as well:

```bash
sudo groupdel celata
rm -r ~/.config/celata ~/.cache/celata
rm -f ~/.config/autostart/celata.desktop
```

## Updating from 0.8.1

Install the newest version over 0.8.1 the same way you installed it: with the package manager or with
`bash celata-setup.sh` of that version. Your settings, the group `celata` and a running
service stay as they are, and the service is not restarted. The package brings the rule for polkit that lets
Celata start the service (see [The service](usage.md#the-service)).

If you set Celata up by hand (see [Manual setup](manual-setup.md)), install the new program as you did
before and run this once, because 0.8.1 did not have the rule:

```bash
celata --polkit-rule | sudo tee /etc/polkit-1/rules.d/49-celata.rules >/dev/null
```

Without the rule, Celata shows "Service could not be started" until you do (see
[Troubleshooting](troubleshooting.md)).

Version 0.8.1 does not look for new versions. To hear about later ones, switch on "Check for new versions" in the
settings of the new version (see
[Privacy of the version check](usage.md#privacy-of-the-version-check)).
