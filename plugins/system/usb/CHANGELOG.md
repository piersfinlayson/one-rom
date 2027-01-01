# Changelog

## [0.3.6] - unreleased

Requires firmware 0.9.0.

A running One ROM's firmware, metadata and system plugin can no longer be erased. Previously they could be, bricking One ROM.

## [0.3.5] - 2026-12-13

Requires firmware 0.8.1.

Fix: One ROM would occasionally stop responding over USB until it was rebooted. This happened when the USB host sent a control request while One ROM's reply to the previous one was still waiting to be collected.

## [0.3.4] - 2026-12-10

Requires firmware 0.8.1.

An I2C host, such as Airfrog, can control and program One ROM over I2C using two One ROM header pins.  Only ORICP's Normal bus mode is supported, not Knock mode.  See [I2C-PROTOCOL.md](I2C-PROTOCOL.md).

With firmware 0.8.2, `ONEROM_CMD_SERVE_SLOT` switches the slot served and `ONEROM_FEAT_SERVE_SLOT` is set.  The picobootx extension is version 1.3.

A PICOBOOT write to the ROM being served leaves no slot recorded as served, because the image is no longer the one loaded from flash.

A PICOBOOT command whose USB host stops part way through is aborted after 5 s without a bulk transfer, and one whose I2C host stops after 1 s without a transaction.  It used to hold One ROM until the host reset the interface, failing every command from the other host with INVALID_STATE.  A command that sends data to the host succeeds if the host already has all of it, and any other fails with UNKNOWN_ERROR.

A reset, INTERFACE_RESET over USB or a write at 0xE3 over I2C, clears the token and command ID in the command status, matching the RP2350 bootloader.

## [0.3.3] - 2026-11-08

Requires firmware 0.8.1.

Reserves its USB DPRAM in the plugin header and reduces its usage by 128 bytes.

Fix: a host request to halt an unused endpoint no longer reads past the end of tinyusb's endpoint table.

With firmware 0.8.1, a plugin that sets `ORA_PROPERTY1_EXCLUSIVE_SERIAL_IN` gets exclusive use of the serial port.  The USB plugin then sends only that plugin's output without any banner.  Logging can instead be retrieved using picoboot.

USB DPRAM can be read over picobootx.

A user plugin can disable/enable both of this plugin's serial ports 1 and 2 and set their descriptions in its peer data block.  The USB plugin's own peer data block contains the serial ports it supports.  See `usb_peer.h`.

REBOOT2's delay now starts when the command is received instead of after the host reads the reply, matching the RP2350 bootloader.

If the reboot fails, REBOOT2 now returns an error instead of success.

The GPIO query reply includes all uses of every GPIO.  This feature has its own capability bit, and the extension version is now 1.2.

Fix: REBOOT2 with a delay of 0 now reboots immediately instead of never rebooting.

## [0.3.2] - 2026-10-06

Windows Device Manager no longer shows an exclamation mark against One ROM.  The first USB interface, which exists for picotool, now has WinUSB bound to it.

Turn standby on and off with a new picobootx command.  It has its own capability bit, and the extension version is now 1.1.

A read or write that runs past the end of the live ROM image fails before anything is transferred.  Previously a very long write could change part of the image first.

Uses One ROM's USB VID and PID from the plugin API.
- Requires firmware 0.8.0.

## [0.3.1] - 2026-09-17

Data received on the CDC OUT endpoint is placed in log channel 1 (if available) for a plugin to read.  If the channel is full, back pressure reaches the host which cannot send more data until space is available.
- Requires firmware 0.7.3.

## [0.3.0] - 2026-09-08

The command a host sends after one the device refused is no longer lost.
Refusing halts both USB endpoints, and clearing them left the device and the
host expecting different packets, so the next command was discarded.

Answer a picoboot host as the RP2350 datasheet specifies, from picobootx 0.6.0.

- Device information was missing the flags word saying what was answered, and
  its leading count was one short.
- A request naming anything this part cannot answer was refused, rather than
  answered in part.
- The flash was reported as taking UF2 downloads, and One ROM has no drive to
  receive one.

Writing flash over picoboot now works.  A page program wrote nothing and
reported success, and could hang the device.

A host that walks away from a reply no longer leaves the device unable to take
another command, and is not served what was left of the reply it abandoned.

Four GPIOs can be under a timed hold at once, rather than eight.  Four is every
spare pin a board exposes that a caller can realistically drive, so the old
figure reserved plugin RAM for pins that do not exist.

Answer what One ROM's LEDs are doing.  A new picobootx command reports one
LED's mode, colour, brightness, period and GPIO, read from the firmware's LED
engine rather than from anything the plugin remembers.  A board without the LED
asked for still answers, saying it has none, which is what lets a host tell that
apart from a One ROM too old to be asked.

Forward One ROM's log to the CDC serial port.  Attach a terminal and the
firmware's and the other plugin's logging appears there, including whatever
accumulated before you attached — on a device nothing had been listening to,
that is its boot log.  Nothing is forwarded until a terminal is present, so a
debug probe still reads the log on a device that merely has USB.

- Every time a terminal opens the port, One ROM names itself first — board,
  firmware version, instance name and serial, and which kinds of logging are
  switched on.  A device that cannot forward its log says so there, rather
  than leaving the port silent.
- A debug probe and a terminal must not both read the log at once.  Both
  advance the same read position, so the output splits arbitrarily between
  them and neither sees all of it.

Take the millisecond clock from the firmware instead of keeping one here.
Firmware v0.7.2 counts plugin uptime itself, derived from TIMER0's free-running
microsecond counter, so the plugin no longer takes TIMER0 out of reset, arms its
alarm or handles an interrupt a thousand times a second.  LED beacons, bounded
GPIO holds, the terminal settle window and tinyusb's own timing all read the
firmware's count.

- `min_fw_version` rises to v0.7.2.  The plugin does not load on firmware older
  than that.
- No `TIMER0_IRQ_0` handler is registered any more, so that interrupt is left
  to whatever else wants it.  The firmware arms no alarm of its own.

Restore the status LED correctly after an LED beacon.  The state to restore now
comes from the firmware, which is where the live one lives.  The plugin used its
own record of what it had last set, so a beacon on a device it had not already
driven the LED on left the LED off.

Rebuilt for One ROM firmware v0.7.2, whose logging functions are now checked by
the compiler.  Several log calls passed `uint32_t` to conversions expecting
`unsigned int`.  The output was already correct, so nothing behaves differently.

## [0.2.1] - 2026-08-09

Add support for overriden serial #s.

Add GPIO control over picobootx: `ONEROM_CMD_GET_CAPS`, `ONEROM_CMD_GPIO_SET`
and `ONEROM_CMD_GPIO_QUERY`.  A host can now drive a GPIO high, low or high
impedance, optionally for a bounded period after which the plugin reverts it
itself, and read back what One ROM is using each GPIO for.

- The hold is timed on the device, not by the host, so a pulse still ends if
  the host goes away part-way through it - the point of the exercise, since the
  motivating case is a wire from a header pad to the host system's reset line.
  Up to 8 GPIOs can be held at once, for at most 60s each; a second
  `ONEROM_CMD_GPIO_SET` on a GPIO replaces that GPIO's pending release.
- `ONEROM_CMD_GPIO_SET` is validated and applied in the picoboot dispatch
  handler rather than deferred to the task loop, so the firmware's refusal of a
  GPIO One ROM is itself using reaches the host as a command status instead of
  being swallowed.
- Capabilities are decided once at plugin init from which plugin-API functions
  the running firmware provides.  On firmware that predates the GPIO API the
  feature bits are clear, `num_gpios` is 0 and the host never sends the
  commands, so `min_fw_version` stays at 0.7.0 and the plugin keeps working
  otherwise.
- The custom-command dispatcher no longer rejects every command that has a data
  phase - it validates the length per command instead, which is what lets the
  two commands that return data work at all.

## [0.2.0] - 2026-07-20

Support firmware v0.7.x

## [0.1.1] - 2026-03-26

Fix live ROM image peek/poke for 28 pin chips

## [0.1.0] - 2026-03-25

First release