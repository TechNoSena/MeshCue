# The on-Pi display

A cyberpunk HUD drawn straight into the Linux framebuffer by the same `meshcue`
binary. No browser, no X, no GPU, no extra packages.

Cyan for structure, amber for numbers, lime for healthy, magenta for blocked or
alerting, and a teal-to-cream ramp for the field itself. Chamfered frames and
corner brackets rather than boxes, with a lot of black between them.

```bash
./tools/meshcue-display.sh         # from a console: Ctrl+Alt+F2, log in, run this
```

The script quietens the console first (kernel messages and the text cursor both
draw straight onto the screen otherwise) and then starts `meshcue --web ./web --ui`.

Roughly 10 MB resident and 3–6 ms per frame at 800×480 on a Pi 3B, against the
250 MB a desktop plus a browser would want. The web dashboard keeps running on
port 8080 at the same time, so you can still watch from a phone.

## What is on screen

- **Field** — the imaging, in eight solid contour bands with a bright line at each
  band edge, over a dotted graticule with axis ticks. A slow sweep passes across it.
- **Crosshair** — the position estimate, with its coordinates in metres.
- **Link attenuation** — the six links as bars; magenta once a link is over half
  blocked, red when a link has gone quiet.
- **Nodes** — online state, packets per second, mean RSSI.
- **Activity trace** — mean disturbance over the last ~24 seconds, auto-ranged.
- **Status rail** — rate, loss, baseline age, confidence, and the CALIBRATE button.
- **Header** — state, how many nodes are up, and the cycle counter.

## Console text flashing over the dashboard

Three things draw on a console besides this program: the blinking text cursor,
kernel messages, and the screen blanker. `tools/meshcue-display.sh` turns all
three off, which is enough in normal use.

There is a fourth level, `--console-graphics`, which puts the console into
graphics mode so it cannot draw at all. **It also stops Ctrl+Alt+Fn working**:
Linux refuses to switch away from a console that is in graphics mode, unless the
program implements the full handshake that X11 does. So it is off by default, and
worth turning on only for a permanent installation where you never switch back to
the desktop.

The dashboard pauses whenever another console is in front and resumes when you
come back, so it never paints over what you switched to.

If the program is ever killed outright while `--console-graphics` was on, the
console can be left blank: type `clear` and press Enter — the shell is still
there, just not drawing. Quitting with **Q** avoids this.

## Where the screen comes from

The framebuffer belongs to whichever virtual console is in front. The desktop is
just another one of those, so you have two ways to run this — you do **not** have
to uninstall anything.

### Keep the desktop, switch between them

The desktop stays exactly as it is on tty7; the dashboard runs on its own console
and you flip between them. From an SSH session:

```bash
sudo chvt 2                       # screen shows console 2
ssh pi@raspberrypi.local          # in that session:
sudo openvt -c 2 -s -- /home/pi/meshcue/meshcue --web /home/pi/meshcue/web --ui
```

Simpler, if you have a keyboard on the Pi: press **Ctrl+Alt+F2**, log in, run
`./meshcue --web ./web --ui`, and press **Ctrl+Alt+F7** to go back to the desktop.

With only a touchscreen and no keyboard, `sudo chvt 2` and `sudo chvt 7` over SSH
are your switch. The dashboard keeps running either way — it just isn't visible
while the desktop is in front.

What this costs: the desktop still holds about 250 MB, and you can only see one
of the two at a time.

### Or give the Pi to the dashboard

If this Pi has no other job, let it start MeshCue by itself: power on, and the
dashboard comes up on the screen with no login and no Ctrl+Alt+F2. Once, from
the MeshCue folder:

```bash
./tools/install-autostart.sh --span 1.0 --nodes 0,1,3 --layout triangle
sudo reboot
```

It switches the Pi to Console Autologin (the desktop stays installed: `startx`),
and runs `tools/meshcue-display.sh` with those options on the Pi's own screen
only — SSH still gets a normal shell. Press **Q** for a shell, `meshcue-start`
to bring the dashboard back. Run the script again with new options to change
them, or with `--off` to go back to booting the desktop.

Either way, the web dashboard stays on port 8080, so a phone or laptop can watch
at the same time.

## Testing it on the Pi, before any nodes exist

Same simulator as on the laptop, pointed at the Pi. In three SSH sessions (or
with `tmux`):

```bash
# 1. the hub, on console 2
sudo chvt 2
sudo openvt -c 2 -s -- /home/pi/meshcue/meshcue --web /home/pi/meshcue/web --ui

# 2. fake nodes, empty room, for 20 seconds so a baseline gets taken
python3 tools/fake-nodes.py --empty

# 3. then someone standing near N0
python3 tools/fake-nodes.py --still 1.0,1.0
```

`fake-nodes.py` can run on the Pi itself (`--host 127.0.0.1`, the default) or on
your laptop pointed at the Pi (`--host <pi-address>`). On the Pi it costs almost
nothing.

Watch for: four nodes online, about 5.5 cycles/s, the field lighting up along the
links that the person crosses, and the crosshair settling near them.

If the screen stays blank, check which console is in front (`fgconsole`) and that
the hub actually started (`journalctl` or its own output).

## Permissions

```bash
sudo usermod -aG video,input $USER     # framebuffer and touch
# log out and back in
```

Without `video` the dashboard says it cannot open `/dev/fb0`; without `input`
touches are ignored but everything else works.

## Controls

| Input | Does |
|---|---|
| Tap **CALIBRATE** | Take a fresh empty-room baseline (10 s) |
| Tap the field | Switch between contour bands and a smooth field |
| `C` | Calibrate |
| `T` | Toggle the field style |
| `Q` | Quit |
| **Ctrl+Alt+F1 … F7** | Switch console. The dashboard pauses while another console is in front and resumes when you come back |

Keys take effect on the keypress — the terminal is put in raw mode, so there is
no Enter to press.

Keys work over SSH too, since the renderer reads stdin.

### If taps land in the wrong place

Touch panels report in their own units and the range is learned from the taps
themselves, so the first tap or two can be off. Every tap prints its raw numbers
in the status bar for three seconds. Watch the largest X and Y you can produce by
tapping the far corners, then pin them:

```bash
./meshcue --web ./web --ui --touch-max 4095,4095
```

## Options

| Option | Default | Notes |
|---|---|---|
| `--ui` | off | draw on the framebuffer |
| `--fb DEV` | `/dev/fb0` | use `fb1` for an SPI panel |
| `--ui-fps N` | 20 | lower it if the Pi is busy |
| `--ui-size WxH` | the panel's own size | force a canvas size |
| `--ui-ppm FILE` | — | render one frame to a PPM file and exit |
| `--touch-max X,Y` | learned | pin the touch range |
| `--no-boot-anim` | — | skip the start-up sequence |
| `--console-graphics` | off | silence the console completely; costs Ctrl+Alt+Fn |

### Checking the look over SSH

```bash
./meshcue --web ./web --ui-ppm /tmp/frame.ppm --ui-size 800x480
```

It waits for data and a baseline, then writes one frame. Copy it over with `scp`
and open it; any image viewer reads PPM.

## Start it at boot

```bash
sudo tee /etc/systemd/system/meshcue.service >/dev/null <<'EOF'
[Unit]
Description=MeshCue hub and display
After=network.target

[Service]
ExecStart=/home/pi/meshcue/meshcue --web /home/pi/meshcue/web --ui --record /home/pi/meshcue/data/session.csv
WorkingDirectory=/home/pi/meshcue
User=pi
SupplementaryGroups=video input
Restart=always
StandardInput=tty
TTYPath=/dev/tty1

[Install]
WantedBy=multi-user.target
EOF
sudo systemctl enable --now meshcue
```

`StandardInput=tty` with `TTYPath=/dev/tty1` is what lets the keys work on the
Pi's own console. Adjust the user and paths to match yours.

## When it doesn't look right

| Symptom | Cause |
|---|---|
| Nothing appears, no error | The desktop is running. Boot to console, or switch with Ctrl+Alt+F1 |
| "cannot open /dev/fb0" | Not in the `video` group yet, or logged in before being added |
| Colours look wrong | A 16-bit panel. It is handled, but tell me the `bits_per_pixel` if it looks off |
| Only part of the screen is used | `--ui-size` is forcing something smaller than the panel |
| Console text flashes over it | Start it with `tools/meshcue-display.sh`, which quietens the console |
| Everything looks washed out | Expected on a cheap 7" panel; the palette is already lifted for it. If structure still disappears, tell me and I will raise it further |
| Field is black and says FIELD QUIET | Working as intended — no disturbance against the baseline. Walk a link, or check the baseline was taken with the room empty |
| Taps do nothing | Not in the `input` group, or the panel reports through a device the renderer isn't reading — tell me what `ls /dev/input/` shows |
