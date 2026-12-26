# Temp Monitor

One small window for the values you would otherwise need four programs for: CPU, graphics card, SSDs, mainboard and power supply. Updated every second, with minimum, maximum, curves, warnings and a stress test.

**English** · [Deutsch](#deutsch)

![Temp Monitor with example values](docs/images/overview.png)

- **Only reads.** It never changes clocks, voltages or fans.
- **Stays on your PC.** No network access, no account, no data collection.
- **Light.** One program of about 12 MB, no services in the background.
- **Panels as you like.** Move, stack, resize and hide them. Choose the values and curves.
- **Three designs.** Calm, test bench and redline, dark or light, each in two colours of your choice.
- **Languages.** English, German, Spanish, Japanese and Simplified Chinese. Translations have not been checked by native speakers yet, corrections are welcome.

## Download

1. Get `TempMonitor-Setup-….exe` from the [releases](https://github.com/timonkoerver-hub/temp-monitor/releases) and run it.
2. Install the free driver [PawnIO](https://pawnio.eu). Without it there is no CPU temperature.
3. For frame rates, install and run [RTSS](https://www.guru3d.com/download/rtss-rivatuner-statistics-server-download/) (it comes with MSI Afterburner).

**Update:** Run the new setup over the old version. Your settings stay.

**Windows shows "Windows protected your PC".** The setup is not signed yet, because a certificate costs money. The program is built from this source code on GitHub. You can check the origin of your file:

```
gh attestation verify TempMonitor-Setup-0.10.0.exe --repo timonkoerver-hub/temp-monitor
```

Requires Windows 10 or 11, 64 bit, and administrator rights for the sensors.

## This is a beta

Everything was compared with other programs on one PC only: Ryzen 7 5800X3D, ASUS ROG STRIX X570-F GAMING, GeForce RTX 5060 Ti, Samsung 990 PRO and 980. All other hardware follows public documentation but has not been tried. Such panels carry the word "Beta".

**You can help:** Open *Settings → About → Save* and attach the file to an [issue](https://github.com/timonkoerver-hub/temp-monitor/issues), with a note whether the values are right. The file contains model names and values, no user name and no serial numbers. Read it before you send it.

| Hardware | Values |
|---|---|
| Ryzen 5000 with up to 8 cores (desktop) | Everything, including PPT, TDC, EDC and values per core |
| Other Ryzen (Zen to Zen 5) | Temperature, power, clocks, load. Voltage on some models |
| Intel Core since 2nd generation | Temperature, power, limits, clocks, load, voltage |
| GeForce | Temperature, power, clocks, load, memory, fans, limits. Hot spot on RTX 50 |
| Radeon since RX 5000 | Temperatures, power, clocks, load, memory, fan |
| NVMe SSDs | Temperature, health, speed, written data |
| ASUS ROG STRIX X570-F GAMING | Mainboard temperatures, fans, voltages of the power supply |

Values that your hardware does not deliver are not shown. A value that should be there but is missing reads "not available", never 0.

**Not included:** Intel graphics, SATA drives, fans and voltages of other mainboards.

## Good to know

- **Power supply:** Its load is an estimate: CPU, graphics card and a base load that you can change. Ordinary power supplies do not report anything.
- **Core clock:** The effective clock. Sleeping cores show low values, as in Ryzen Master. Other programs often show the clock that is set.
- **Temperature of other Ryzen:** The value for the fan control (Tctl), as in MSI Afterburner. It falls slowly, so after a load it stays several degrees above the average that Ryzen Master shows.
- **Anti-cheat:** Some games refuse to start while the PawnIO driver is loaded. Temp Monitor cannot change that.

## Designs

The picture at the top shows *Calm*. The other two:

| Test bench | Redline |
|---|---|
| ![Design Test bench with example values](docs/images/test-bench.png) | ![Design Redline with example values](docs/images/redline.png) |

Choose under *Settings → Design*. Every design can be dark, light or follow Windows, and remembers its own two colours.

![Settings with the choice of design and two colour wheels](docs/images/colours.png)

- **Primary** colours curves, bars and switches, **secondary** colours window and surfaces.
- The wheel sets hue and saturation. Temp Monitor sets the brightness, so that text stays readable.
- The colour of warnings never changes.

## Stress test

![Stress test panel](docs/images/stress-test.png)

Loads CPU, graphics card, RAM and one SSD, one by one or together, and checks every result. It never starts on its own.

It ends at once when

- a result is wrong,
- the graphics card or the SSD reaches its temperature limit,
- the CPU gets 3 °C hotter than its limit. Many processors reach the limit itself under full load and then slow down, which is normal,
- no temperature arrives for 5 seconds.

The SSD test writes 4 GB once and then only reads. The file deletes itself. If Windows crashes during the test, the folder `TempMonitor-Stresstest` stays on that drive until the next SSD test. You can delete it.

**Save your work first.** An unstable PC can crash under load, and finding that out is the purpose of the test. Use it at your own risk.

## Files

| What | Where |
|---|---|
| Settings | `%LOCALAPPDATA%\TempMonitor\settings.toml` |
| CSV logs and diagnosis files | `Documents\Temp Monitor` |

Both stay when you uninstall the program.

## Build it yourself

Needs [Rust](https://rustup.rs) with the MSVC tools.

```
cargo test --workspace
cargo build --release -p temp-monitor -p temp-monitor-stress
```

`crates/sensors` reads the hardware, `crates/app` is the window, `crates/stress` makes the load. Tests that need real sensors are marked `ignored`.

## License

[MIT](LICENSE). The libraries have their own licenses, listed in `THIRD-PARTY-NOTICES.txt` in the program folder. Sensor access uses the signed modules of [PawnIO](https://github.com/namazso/PawnIO.Modules) (LGPL-2.1-or-later).

[![Made with Slint](https://raw.githubusercontent.com/slint-ui/slint/master/logo/MadeWithSlint-logo-whitebg.png)](https://slint.dev)

---

## Deutsch

Ein kleines Fenster für alles, wofür man sonst vier Programme braucht: CPU, Grafikkarte, SSDs, Mainboard und Netzteil. Jede Sekunde aktuell, mit Minimum, Maximum, Kurven, Warnungen und Stresstest.

- **Liest nur.** Verändert weder Takt noch Spannung noch Lüfter.
- **Bleibt auf dem PC.** Kein Netzwerkzugriff, kein Konto, keine Datensammlung.
- **Fenster nach Wunsch.** Verschieben, stapeln, vergrössern, ausblenden. Werte und Kurven sind wählbar.
- **Drei Designs.** Ruhig, Prüfstand und Grenzbereich, dunkel oder hell, jedes in zwei Farben nach Wahl. Bilder stehen oben unter [Designs](#designs).

### Installieren

1. `TempMonitor-Setup-….exe` von der [Release-Seite](https://github.com/timonkoerver-hub/temp-monitor/releases) laden und starten.
2. Den kostenlosen Treiber [PawnIO](https://pawnio.eu) installieren. Ohne ihn gibt es keine CPU-Temperatur.
3. Für die Bildrate muss RTSS laufen (kommt mit MSI Afterburner).

**Aktualisieren:** Neues Setup über die alte Version laufen lassen. Die Einstellungen bleiben.

**Windows meldet "Der Computer wurde durch Windows geschützt".** Das Setup ist noch nicht signiert, weil ein Zertifikat Geld kostet. Gebaut wird es auf GitHub aus diesem Quellcode.

Nötig sind Windows 10 oder 11 mit 64 Bit und Adminrechte für die Sensoren.

### Das ist eine Beta

Verglichen wurden alle Werte bisher nur auf einem PC: Ryzen 7 5800X3D, ASUS ROG STRIX X570-F GAMING, GeForce RTX 5060 Ti, Samsung 990 PRO und 980. Fenster anderer Hardware tragen das Wort "Beta". Welche Hardware welche Werte liefert, steht in der Tabelle oben.

**So hilfst du mit:** *Einstellungen → Über → Speichern*, dann die Datei an ein [Issue](https://github.com/timonkoerver-hub/temp-monitor/issues) hängen und schreiben, ob die Werte stimmen. Sie enthält Modellnamen und Werte, keinen Benutzernamen und keine Seriennummern.

### Gut zu wissen

- **Netzteil:** Die Last ist geschätzt aus CPU, Grafikkarte und einer einstellbaren Grundlast.
- **Anti-Cheat:** Manche Spiele starten nicht, solange der Treiber PawnIO geladen ist.
- **Stresstest:** Vorher Arbeit speichern, ein instabiler PC kann abstürzen. Der Test endet sofort bei einem Rechenfehler, an der Temperaturgrenze von Grafikkarte oder SSD, 3 °C über der Grenze der CPU und nach 5 Sekunden ohne Temperatur. Benutzung auf eigene Gefahr.
- **Deinstallieren:** Einstellungen und Protokolle bleiben liegen.
