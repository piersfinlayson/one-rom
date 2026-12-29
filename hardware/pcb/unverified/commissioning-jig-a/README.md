# Commissioning Jig Rev A

Connects a panelised strip of four One ROMs to a USB hub so they can be commissioned simultaneously with [`commission.sh`](/scripts/commission.sh)'s `--count` option.

The board has two rows of four upright USB-C plugs, for inline and upright USB-C One ROMs. Each plug is wired to a USB-C socket which should be connected to a hub. The plugs spacings are:
- 18.69mm - 28C4/28D3
- 18.34mm - 24F/24G

Mount it using M4 screws with spacers at least 3mm high to leave room for the cables to connect.

Use ordinary USB-C cables. One ROM may not power up with a 100W or Thunderbolt cable.
