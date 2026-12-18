# OnePlus 6 PMI8998 Charger Module (`qcom_pmi8998_charger.ko`)

Fixes four hardware-verified bugs in Mobian `6.12-sdm845` (`6.12.49-1`) `drivers/power/supply/qcom_pmi8998_charger.c` that cause the OnePlus 6 to stop charging around 86–90% on wall chargers and drain under load on USB-C ports.

## Root Cause (verified from live PMI8998 SMB2 registers)

1. **JEITA warm soft-limit zeroes fast-charge current (`0x1061` vs `0x1092`):**
   Mainline `smb2_init_seq` caps `FAST_CHARGE_CURRENT_CFG (0x1061)` at `1000 mA` (`0x28`), but leaves OnePlus 6 OTP `JEITA_CCCOMP_CFG (0x1092)` at `1000 mA` (`0x28`, subtractive). When the battery enters the warm soft-limit zone (`~40–45 °C`), hardware computes `max(0, 1000 - 1000) = 0 mA`, latching `TERMINATE_CHARGE`/`INHIBIT_CHARGE` (`status=Full`, `current_now=0`, `voltage_now=0`) around 86–90%.
2. **Premature `CHARGER_INHIBIT_BIT` latch (`0x1051`):**
   `CHGR_CFG2` enables `CHARGER_INHIBIT_BIT` with a `100 mV` threshold (`0x1072 = 0x01`), inhibiting charge whenever battery voltage is within `100 mV` of JEITA-reduced float voltage even though `I_TERM_BIT = 0` and `AUTO_RECHG_BIT = 0` already handle safe termination and recharge.
3. **USB-C `TYPE_C_STATUS_1` (`0x130b`) ignored + `USBIN_MODE_CHG_BIT = 0` (`0x1366`):**
   `smb2_apsd_get_charger_type()` inspects only BC 1.2 `APSD_RESULT_STATUS (0x1308)`, ignoring USB-C `UFP_TYPEC_RD1P5_BIT` / `UFP_TYPEC_RD3P0_BIT` (1.5 A / 3.0 A) and leaving `USBIN_ICL_OPTIONS` in 500 mA USB 5/1 mode (`USBIN_MODE_CHG_BIT = 0`). USB-C PD wall chargers without BC 1.2 D+/D- shorting and USB-C hosts stay capped at `500 mA` (`2.4 W`), causing net battery drain under load.
4. **Unmasked `switch (stat)` in `smb2_get_prop_health()`:**
   `BATTERY_CHARGER_STATUS_2 (0x1007)` has `INPUT_CURRENT_LIMITED_BIT` (`BIT(7) = 0x80`) set almost continuously, so `switch (stat)` compares `0x88` against `0x08` (`HOT_SOFT_LIMIT`) and always reports `Good` instead of `Warm` / `Overheat` / `Cool` / `Cold`.

## Battery-Safety Invariants

- **`JEITA_EN_HARDLIMIT_BIT` stays 100% enabled** (explicitly enforced in `smb2_init_seq`); hardware hot/cold hard cutoffs are never disabled.
- **`FLOAT_VOLTAGE_CFG` (`0x1070`) is never raised** above the stock device-tree `voltage-max-design-microvolt` (`4.40 V`).
- **`FAST_CHARGE_CURRENT_CFG` (`0x1061`) stays capped at `1000 mA`**; `JEITA_CCCOMP_CFG` (`0x1092`) is set to `500 mA` so warm soft-limit tapers conservatively to `500 mA` instead of `0 mA`.
- **Automatic USB-C Rp negotiation is capped at `CURRENT_MAX_UA` (`1500 mA`)**, and the HC override is reset to `500 mA` USB 5/1 mode on init, unplug (`usb-plugin` IRQ and status work), and legacy SDP detection so a 1.5 A limit never carries onto a 500 mA USB 2.0 host port.

## Build, Install, and Rollback

```sh
# Offline arm64 W=1 compile & vermagic verification (host):
./build-module.sh --compile-check /tmp/charger-work

# Offline arm64 cross-build producing an installable artifact
# (requires target phone's /boot/config-6.12-sdm845, Module.symvers, and uname -v):
SYMVERS=/path/to/Module.symvers \
KERNEL_CONFIG=/path/to/config-6.12-sdm845 \
KERNEL_BUILD='#6.12.49-1 SMP PREEMPT ...' \
  ./build-module.sh --cross /tmp/charger-out /tmp/charger-work

# Native phone build (produces exact running-kernel symbol CRCs):
./build-module.sh /root/charger-out

# Install on phone (takes effect on next boot; never alters stock /lib/modules/.../kernel):
./charger-module.sh install /root/charger-out
./charger-module.sh status

# Roll back to stock module:
./charger-module.sh remove
```

## License

The kernel patch under `patches/` and any `qcom_pmi8998_charger.ko` binary built from it are licensed under **GPL-2.0-only**, matching Linux `drivers/power/supply/qcom_pmi8998_charger.c`. The scripts, documentation, and tests in this directory follow the repository license.
