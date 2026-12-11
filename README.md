# DSControl (Option 1 — Démon passif zéro latence)

Démon Rust léger et sans dépendance externe pour économiser la batterie d’une **DualShock 4** (`054C:09CC` v2 / `054C:05C4` v1) sous Linux (`hid_playstation`) **sans modifier le pilote noyau** et **sans proxy d’entrée** (`0 µs` de latence ajoutée).

## Fonctionnalités
- **Lightbar en mode veilleuse clignotante lente** (`0,0,6` par défaut, impulsion `600 ms` allumée puis `5000 ms` éteinte — paramétrable librement) via `sysfs` (`leds`) avec fallback automatique sur `/dev/hidraw*` (rapport `0x11` LED-only avec CRC32 en BT, `0x05` en USB) si les règles `udev` ne sont pas encore installées.
- **Clignotement uniquement sur batterie** : la veilleuse ne clignote que quand la batterie se décharge (`status = Discharging`). En charge (`Charging` / `Full`), la couleur chargée par `charging_rgb` reste fixe.
- **Extinction par `1,1,1`** : la manette ignore un rapport `0,0,0` et garde sa couleur précédente, et elle ignore aussi `global = 0`. Le démon envoie donc toujours `global = 1` et écrit `1,1,1` pour éteindre. La Lightbar est alors presque éteinte, sombre et sans couleur dominante.
- **Long Light-Off intelligent** : éteint la Lightbar au mieux (`1,1,1`, voir ci-dessus) après `light_off_secs` (défaut `300` s = 5 min) d’inactivité réelle, et relance instantanément au moindre appui. Ignoré pendant la charge.
- **Détection d’inactivité avec deadzone** : lit `/dev/input/event*` en lecture seule (`O_RDONLY | O_NONBLOCK`, sans `EVIOCGRAB`) et ignore le *stick drift* (`stick_deadzone = 14`, `trigger_deadzone = 8`).
- **Extinction Bluetooth automatique** : après `disconnect_secs` (défaut `900` s = 15 min) d’inactivité, appelle `org.bluez.Device1.Disconnect` via `busctl` (fallback `bluetoothctl`) pour éteindre la manette et libérer l’adaptateur Bluetooth hôte.
- **Alerte batterie faible & état de charge** : bascule en veilleuse rouge très douce (`10,0,0`) sous `15 %` sur batterie, ou vert doux (`0,6,0`) en charge (fixe, sans clignotement). La déconnexion Bluetooth automatique est aussi ignorée pendant la charge.

## Installation

### Option A — Arch Linux (`pacman` / `makepkg`)
```bash
makepkg -si
systemctl --user enable --now dscontrol.service
```
*(La configuration système par défaut est dans `/etc/dscontrol/config.conf`, surchargeable par `~/.config/dscontrol/config.conf`.)*

### Option B — Sans `pacman` (`script_install.sh`)
Installation utilisateur (`~/.local/bin/dscontrol` + unité `systemd --user`) :
```bash
./script_install.sh --user
```
Ou installation système (`/usr/local/bin/dscontrol` + `/etc/udev/rules.d/99-dscontrol.rules` + `/etc/dscontrol/config.conf`) :
```bash
sudo ./script_install.sh --system
systemctl --user enable --now dscontrol.service
```
Désinstallation : `./script_install.sh --uninstall` (ou `sudo ./script_install.sh --system --uninstall`).

## Utilisation CLI
```bash
dscontrol --status          # État manette, batterie, LED, hidraw
dscontrol --once            # Applique la veilleuse immédiatement puis quitte
dscontrol --set-led 0,0,0   # Éteint la Lightbar immédiatement (écrit 1,1,1)
dscontrol --dry-run -v      # Simulation sans modifier LED ni déconnecter
```

## Couper le rumble sans proxy `uinput` (Option 1)
Comme le démon reste 100 % passif, les jeux ou émulateurs peuvent encore envoyer des commandes `EV_FF` directement au noyau :
- **Jeux & Émulateurs (Dolphin, PCSX2, RPCS3, RetroArch, etc.)** : désactiver *Rumble / Vibration* dans les paramètres manette.
- **Blocage accès direct `hidraw` / gyro / touchpad** : décommenter les règles optionnelles dans `contrib/99-dscontrol.rules` pour empêcher les jeux/Proton de contourner `evdev` via `hidraw` ou d'ouvrir `Motion Sensors` / `Touchpad`.
- Si tu souhaites plus tard un blocage **100 % universel** des vibrations au niveau système (même pour les jeux sans option), on pourra ajouter un mode `HID-BPF` ou un relais `uinput` sans `EV_FF`.
