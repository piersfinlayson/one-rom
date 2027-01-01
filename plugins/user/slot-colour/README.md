# One ROM Slot Colour

A user plugin that lights One ROM's RGB LED using a different colour depending on
the slot (image) served. The colour changes when the slot is switched while One
ROM runs.

Requires One ROM firmware v0.9.0 or later.

| Slot | Colour |
| --- | --- |
| 0 | Red |
| 1 | Green |
| 2 | Blue |
| 3 | Yellow |
| 4 | Cyan |
| 5 | Magenta |
| 6 | Orange |
| 7 | White |

The colours wrap if a slot > 7 is served.  The LED is off while the image served
didn't come from a flash slot, for example after a live write to it.

## Building

```bash
make
```

This creates `build/plugin_user.bin`.
