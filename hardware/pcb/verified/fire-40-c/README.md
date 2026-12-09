# Fire 40 Rev C

An upright USB-C variant of fire-40-b - the connector sticks up out of the board rather than lying flat, which helps where there is too little room at the edge of One ROM to plug in a cable.  It is not preferred over fire-40-b - the two connector orientations are complementary.

**Has components on both sides of the board.**

There are two versions of the BOM/POS files:
- Regular (2MB): `fire-40-c-bom.csv` and `fire-40-c-all-pos.csv`
- Large (4MB): `fire-40-c-large-bom.csv` and `fire-40-c-large-all-pos.csv`.  Adds U5, a second 2MB flash chip.

Regular (2MB) has been verified.  Large (4MB) has not.

## Large (4MB)

One ROM must be programmed to use the second flash chip.

First, test it:

```bash
onerom program --plugin usb --plugin ext-flash --slot type=27c200,standby=on
onerom console
```

Type `y` then Enter.  The test takes 20-25s and should end with `PASS`.

Then enable it (this cannot be undone):

```bash
onerom hardware set-size --board fire-40-c --size L
```

See [Second Flash Chip](/docs/SECOND-FLASH.md) for more details.
