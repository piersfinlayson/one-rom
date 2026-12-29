# One ROM Pin Diagnostics

A user plugin that helps detect shorted and badly soldered pins on a One ROM.

**DO NOT ground pins while One ROM is installed in a host. Doing so can damage
the host and One ROM.**

Requires One ROM firmware v0.8.0 or later.

## Building

```bash
make
```

## Running

1. Remove One ROM from the host, remove any jumpers and connect USB.
2. Program it with the plugin, for example on a 28 pin One ROM:

   ```bash
   onerom program --plugin usb --plugin pin-diagnostics \
                  --slot standby=on,type=2764
   ```

3. Run `onerom monitor log`. Shorted and externally pulled pins at boot time
   are listed, followed by a picture of the socket and header.
4. Connect each ROM, image select and X pin to GND in turn. It is recommended
   to do this through a resistor, with a value around 1K ohms. If a pin isn't
   displayed inverted while connected it indicates one or more of:
   - lack of continuity between the pin and the RP235x microcontroller (poorly
     soldered pin, bad trace, or poorly soldered RP235x)
   - a burnt-out RP235x GPIO pad

Do not connect the 5V, RUN or BOOTSEL header pins to GND. To see which header pins
are which, run:

```bash
onerom inspect header
```

One ROM doesn't serve a ROM image while this plugin is installed.
