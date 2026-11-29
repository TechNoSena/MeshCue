# MeshCue nodes

All boards: ESP32-WROVER module with an on-board PCB antenna (not the -IE variant,
which has a U.FL connector instead), chip ESP32-D0WD-V3 (rev v3.1), 40 MHz crystal.

| Node | Label | WiFi STA MAC | Boots on power-up without EN? |
|---|---|---|---|
| N0 | 1 | `e0:8c:fe:b9:57:6c` | No (needs EN press; add 10 µF EN→GND) |
| N1 | 2 | `28:05:a5:45:08:30` | ? |
| N2 | 3 | `e0:8c:fe:b9:5e:5c` | ? |
| N3 | 4 | `28:05:a5:45:16:04` | ? |

```c
// firmware lookup table (NODE_ID = index)
static const uint8_t NODE_MACS[4][6] = {
    {0xe0, 0x8c, 0xfe, 0xb9, 0x57, 0x6c}, // N0
    {0x28, 0x05, 0xa5, 0x45, 0x08, 0x30}, // N1
    {0xe0, 0x8c, 0xfe, 0xb9, 0x5e, 0x5c}, // N2
    {0x28, 0x05, 0xa5, 0x45, 0x16, 0x04}, // N3
};
```

Phase 1 (CSI bring-up with esp-csi csi_send/csi_recv): **done**. The CSI visibly reacts to walking through the link.

## Powering them

These boards reset when the radio starts if they are run from a laptop USB port:
the PHY calibration surge collapses the 5 V rail and the USB adapter drops off
with it. It is not firmware — Espressif's own `csi_send` example does the same,
while `hello_world`, which never starts the radio, runs indefinitely.

So: **flash over USB, then run from a 5 V 2 A charger.** Press EN once after
powering. To keep the serial monitor working while the radio runs, add a
470–1000 µF electrolytic capacitor across the board's 5V and GND pins
(negative leg to GND), or feed the board from a powered hub.
