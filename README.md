# archdrop

Send files, links and copied text from Arch Linux to an Android phone, and get them from the phone, through the Quick Share that the phone already has. To send, a window shows a QR code, and the phone that scans it gets the files. To receive, you share from the phone to this PC and click Accept. **The phone needs no app, no account and no pairing.** The files go straight over your Wi-Fi, not over the internet.

| 1. Choose, scan | 2. Done |
|---|---|
| ![The window with a QR code, a countdown and the list of files](docs/window-code.png) | ![The same window during a send, with the progress of each file](docs/window-sending.png) |

The project is called archdrop. The command and its window are called `androp`.

## You need

| | |
|---|---|
| PC | Arch Linux or a relative (CachyOS, EndeavourOS, Manjaro), 64-bit Intel or AMD, on Wayland |
| Bluetooth | On the PC, switched on. It only wakes the phone; the files go over Wi-Fi |
| Phone | Android with Quick Share, which comes with Google Play services |
| Network | Both on the same Wi-Fi. The PC can also be on a cable to the same router |

## Download and install

```sh
curl -LO https://github.com/talon270/archdrop/releases/latest/download/archdrop-x86_64.pkg.tar.zst
sudo pacman -U archdrop-x86_64.pkg.tar.zst
sudo systemctl enable --now bluetooth
```

pacman fetches the few libraries it needs. If it complains about versions, update first with `sudo pacman -Syu`. You can also download the file by hand from the [releases page](https://github.com/talon270/archdrop/releases/latest). GitHub builds it from the code you see here, on a clean Arch system.

**To update,** run the first two lines again. archdrop is not in the AUR, and it does not look for updates by itself.

**To remove it,** run `sudo pacman -Rs archdrop`. It leaves no settings behind.

### Build it yourself

As a package, on Arch. This takes 5 to 15 minutes:

```sh
sudo pacman -S --needed base-devel git
git clone https://github.com/talon270/archdrop.git
cd archdrop/packaging
makepkg -si
```

On another distribution, install Rust, `protoc`, `wl-clipboard`, BlueZ, and the development files of WebKitGTK 4.1, GTK 3 and D-Bus. Then `./install.sh` puts the program in `~/.local/bin`. **Nobody has tried this outside Arch yet.**

## Send to the phone

Open **androp** from your app menu, or run:

| Command | It sends |
|---|---|
| `androp` | What you choose, drop into the window, or paste with Ctrl+V |
| `androp send FILE…` | Those files |
| `androp clip` | What you copied last: files, a picture, a link or text |

Then point the phone's camera at the code and open the link. The phone can stay hidden: you do not have to set Quick Share to "Everyone". Files usually land in the phone's Downloads.

The code is valid for 2 minutes and for one phone. If the phone asks you to accept anyway, compare the PIN in the window with the one on the phone.

In the window, Ctrl+O chooses files, Ctrl+V pastes and Esc closes it, but not during a send. Folders cannot be sent: zip them first.

## Get something from the phone

1. Open `androp` with nothing to send. While this window is open, phones on your Wi-Fi can see this PC.
2. On the phone, tap Share, then Quick Share, then the name of this PC. The window shows the name.
3. Compare the PIN in the window with the one on the phone, and click Accept.

Files go to your Downloads folder. A link gets two buttons, Open link and Copy. Text gets Copy, and the window does not show it. A phone waits about a minute for your answer. It can send up to 500 files at a time.

**If your PC has a firewall, open TCP port 9300,** for example with `sudo ufw allow 9300/tcp`. Packet uses the same port, so only one of the two can receive at a time. Sending needs no open port.

## Set it up for one-click sending

**A key for the clipboard.** Copy something, press the key, scan. Bind `androp clip` in your desktop's keyboard settings. In Hyprland:

```lua
-- hyprland.lua
hl.bind("SUPER + SHIFT + V", hl.dsp.exec_cmd("androp clip"))
hl.bind("SUPER + SHIFT + D", hl.dsp.exec_cmd("androp"))
```

```ini
# hyprland.conf
bind = SUPER SHIFT, V, exec, androp clip
bind = SUPER SHIFT, D, exec, androp
```

**"Send to phone" in Thunar.** Open Edit, then "Configure custom actions", and add one:

- Name: `Send to phone`
- Command: `androp send %F`
- Appearance conditions: file pattern `*`, and tick everything except "Directories"

If you used `install.sh`, write the full path (`/home/you/.local/bin/androp`) in both places.

## If it does not work

| What you see | What to do |
|---|---|
| "Nobody scanned the code", but you did | Check that both are on the same Wi-Fi. Guest, hotel and campus networks often stop devices from seeing each other: use your own router. A phone hotspot may work too, but that is not tested. Then check that the PC's firewall allows mDNS (UDP port 5353) |
| The phone opens a web page and nothing more | Quick Share is off or old. Turn it on in the phone's settings, and update Google Play services |
| "Bluetooth is off on this PC" | Click "Turn on Bluetooth" in the window |
| "Bluetooth on this PC failed" | Run `systemctl status bluetooth`. Some old adapters cannot send the signal (Bluetooth LE) |
| "It does not take the connection" | A VPN on the phone or the PC, or a network that separates devices |
| The phone does not list this PC | Both must be on the same Wi-Fi, and the `androp` window must be open and empty. Then check the firewall: TCP port 9300 and UDP port 5353 |
| "Packet or another androp window is receiving already" | Close the other one, then open androp again |
| "Not confirmed" | The phone took every byte but did not say that it finished. Look if the file is there |

For anything else, open an [issue](https://github.com/talon270/archdrop/issues) with the phone's model, its Android version and the text from the window.

## The things most sharing tools get wrong

**The code decides who gets the files, not the name of a phone.** Anybody can call a phone "Galaxy M13". A phone that scanned the code proves it, and androp connects to no other. Each window makes a new code, so a photo of an old one is worth nothing.

**"Sent" means that the phone confirmed it.** The phone must take every byte and then close the transfer itself. If only the last part is missing, the window says "not confirmed" and not "sent".

**A file that changes during the send counts as failed.** The phone would keep a broken copy that looks complete.

**The window never shows copied text.** It says "Copied text, 18 characters", because what you copied can be a password. Text from the phone gets the same treatment. Only a link is shown, because you should read it before you open it.

**Your PC is not visible all day.** Phones can see it only while the empty window is open. Otherwise every stranger on a campus network could put a question on your screen.

**A half file never looks like a whole one.** A file from the phone is called `trip.mp4.part` until every byte is there. If the transfer stops, the part is removed, and the window says which files are complete. An existing file is never replaced: the new one becomes `trip (1).mp4`.

**Bluetooth sends a signal only while a code is on the screen.** It is never switched on without your click.

## What is solid and what is not

| Solid | Not |
|---|---|
| Nothing Phone 4a: five sends by code, all arrived, while it was hidden | Every other phone. A Samsung Galaxy M13 took one send by code from an earlier test program, not from this window |
| 4.4 GB in one file, to a stand-in phone on the same PC, with under 60 MB of memory | Speed on real Wi-Fi: measured once, about 6 to 8 MB/s |
| From a Nothing Phone 4a to the PC: links, one photo and six pictures at once, with a test program that uses the same code | This window with a real phone, links from Instagram, and every other phone |
| File names in any script, empty files, many files at once | Other distributions, and desktops other than Hyprland |

**Google can break it at any update.** Quick Share has no public description, and this rests on what people worked out. If that happens, the window says that the phone answered in a way androp does not know.

**The code is as private as your screen and your Wi-Fi.** Somebody who photographs the screen can take the files before you do. A hostile device on the same Wi-Fi could copy the proof that your phone announces, and race it. [How it works](docs/HOW-IT-WORKS.md) has the details.

**Anybody on your Wi-Fi can ask to send you something** while the empty window is open, under any name. Nothing is kept before you click Accept, and the PIN is the only proof that the question comes from your phone.

## Privacy

No account, no server, no statistics. androp keeps no list of phones or sends. A copied picture lies in `~/.cache/androp/` until the window closes.

## Credits and licence

The encrypted transfer comes from [rquickshare](https://github.com/Martichou/rquickshare) by Martichou, through the [fork by nozwock](https://github.com/nozwock/rquickshare); [`rqs_lib/ANDROP.md`](rqs_lib/ANDROP.md) lists what is changed. [NearDrop](https://github.com/grishka/NearDrop) by grishka worked out the QR code.

GPL-3.0. The fonts in `ui/fonts/` are under the SIL Open Font License. Quick Share and Android are trademarks of Google, and this project has no connection to Google or Samsung.
