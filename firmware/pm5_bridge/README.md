# PM5 Bridge FAP

This Flipper app connects `flipper pm5 --pm5-transport flipper` and the
open-source iOS and Android FlipperHero builds to a Proxmark 5 plugged into the
Flipper Zero's GPIO transfer module (`CEP`, side USB-C port).

It starts only in RPC mode, enables 5 V OTG if needed, performs the PM5 CEP
single-wire handshake (`PB2` 2400 baud + `PC3` CC role), and forwards valid PM3
NG frames between Flipper `AppDataExchangeRequest` messages and the PM5's
external SPI bus.

## Install

Install the compiled FAP onto the Flipper SD card as:

```sh
flipper put build/f7-firmware-C/.extapps/pm5_bridge.fap /ext/apps/GPIO/pm5_bridge.fap
```

## Build from Momentum source

From the parent folder containing both checkouts:

```sh
ln -s "$PWD/flipper-cli/firmware/pm5_bridge" "$PWD/Momentum-Firmware/applications_user/pm5_bridge"
cd Momentum-Firmware
./fbt fap_pm5_bridge
```

The output is `build/f7-firmware-C/.extapps/pm5_bridge.fap`. Install it at
`/ext/apps/GPIO/pm5_bridge.fap`, then remove only the temporary
`applications_user/pm5_bridge` symlink from the firmware checkout.
