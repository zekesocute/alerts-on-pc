# Alerts on PC — Linux developer preview

A local desktop accessibility companion intended to make urgent weather warnings noticeable while gaming with headphones. It checks the National Weather Service (NWS) directly. It is independent of any website and does not publish a feed.

**Not a certified or guaranteed emergency alerting system. Do not rely on this as your only warning source.** Keep official Wireless Emergency Alerts enabled and maintain a second independent alert source such as NOAA Weather Radio appropriate to your location. Network outages, sleep, power loss, provider outages, device disconnects, volume/mute, compositor policy, and software faults can prevent timely delivery. This candidate has not yet been field validated for public release.

## Intended platform
Arch Linux, a logged-in KDE Plasma Wayland session, PipeWire + WirePlumber with the PulseAudio compatibility server. Native visual overlays require Qt 6 and KDE LayerShellQt. Other Linux distributions may work but have not been validated. No Windows package or compatibility commitment is included. No administrator/root daemon is required.

## Install (recommended)
Use the prebuilt Arch Linux package from [GitHub Releases](https://github.com/zekesocute/alerts-on-pc/releases) if one is available for your platform. Install the downloaded `.pkg.tar.zst` with `sudo pacman -U /path/to/package.pkg.tar.zst`, then launch **Alerts on PC** from your KDE application menu. The guided installer provisions the two exact audio assets, configures your private location, and requires confirmed diagnostics and explicit enablement before starting the public user service. No build tools are needed with the prebuilt package. Do not install or run two instances for the same PC/configuration.

## Manual source build (advanced)
Use the procedure below only if you intentionally choose to build from source. Stop the existing Alerts on PC service before updating/replacing its binaries; keep independent official alerts enabled. Prerequisites: Rust stable (source tested with 1.91.1), Cargo, a C++ compiler, CMake, Qt6 Base and LayerShellQt development files; runtime CLI dependencies: `pactl`, `pw-play`, `pw-dump`, `pw-cli`, `amixer` (alsa-utils), `notify-send`, GNU `timeout`. Native TLS root CA certificates are required. Review the source and dependency terms before redistribution.

```bash
(
set -euo pipefail
umask 077
test "$EUID" -ne 0
cargo build --release --locked
cmake -S visual -B visual-build -DCMAKE_BUILD_TYPE=Release
cmake --build visual-build
install -d -m 755 "$HOME/.local/bin"
install -m 755 target/release/local-emergency-alert "$HOME/.local/bin/nws-alert"
install -m 755 visual-build/nws-alert-visual "$HOME/.local/bin/nws-alert-visual"

base="$HOME/.config/nws-alert"
assets="packaging/arch/files/usr/share/alerts-on-pc"
mkdir -p "$HOME/.config"
if [[ ! -e "$base" && ! -L "$base" ]]; then
  mkdir -m 700 "$base"
fi
[[ -d "$base" && ! -L "$base" && "$(stat -c '%u %a' "$base")" == "$EUID 700" ]]
[[ "$(realpath "$base")" == "$base" ]]

# Verify the tracked licensed inputs before copying either file.
sha256sum -c <<EOF
2418cf51fcab4b4cb1d1171f9fad9ee65f26a9866840324c22685acaf41761b7  $assets/alarm.ogg
864b0fe1e6141f6c2a0929b27b4544021b599704818eb7e7a8728a8b4af669c4  $assets/diagnostic.wav
EOF
for asset in alarm.ogg diagnostic.wav; do
  # Never replace an existing user file or follow a symlink.
  if [[ ! -e "$base/$asset" && ! -L "$base/$asset" ]]; then
    install -m 600 "$assets/$asset" "$base/$asset"
  fi
  [[ -f "$base/$asset" && ! -L "$base/$asset" ]]
  [[ "$(stat -c '%u %a %h' "$base/$asset")" == "$EUID 600 1" ]]
done
sha256sum -c <<EOF
2418cf51fcab4b4cb1d1171f9fad9ee65f26a9866840324c22685acaf41761b7  $base/alarm.ogg
864b0fe1e6141f6c2a0929b27b4544021b599704818eb7e7a8728a8b4af669c4  $base/diagnostic.wav
EOF
if [[ ! -e "$base/config.json" && ! -L "$base/config.json" ]]; then
  "$HOME/.local/bin/nws-alert" --setup "$base"
fi
)
```

These checks must succeed before starting the service. If an existing asset has an incorrect hash, mode, owner or link count, stop and resolve it safely rather than replacing it automatically. `alarm.ogg` is required for verified emergency operation; `diagnostic.wav` is independently required for the ordinary routing diagnostic. Neither should be played directly as a setup test; use only the documented diagnostic command.

The guided `--setup` asks for a two-letter U.S. state/territory, your county or equivalent, and a contact identifier. It fetches the current published [NWS county/forecast-zone correlation catalog](https://www.weather.gov/gis/ZoneCounty) through HTTPS. The county is matched on your PC; no address, coordinates, location lookup service or third-party account is required. Choose the correct result, review its county and overlapping public forecast zone codes, and confirm before saving the private configuration. The live API query uses only the county C-code; the forecast-zone IDs are retained locally to validate returned alerts. As the [NWS Geolocation Guide](https://www.weather.gov/media/documentation/docs/NWS_Geolocation.pdf) explains, county queries include both county-based and intersecting zone-based products, unlike zone-only queries which can miss tornado warnings. In regions where an NWS catalog names multiple county subdivisions, the full matching FIPS county and all overlapping public zones are selected to avoid missing warnings. This can alert for parts of neighboring counties. No active alerts are fetched and no sound is played in setup. The command will not overwrite an existing configuration. To change location, stop the service and move the existing config to a private backup, then run setup again. Re-run setup when moving or after relevant NWS zone changes.

Manual fallback for network/catalog issues: install `config.example.json` as `~/.config/nws-alert/config.json` with mode 0600, replacing the fictitious county code with an official county UGC C-code, `zones` with the corresponding public forecast zone Z-codes, and `same` with the corresponding six-digit SAME county code; use official NWS data rather than guessing. Only explicitly configured county identifiers go in the HTTPS query. Up to eight county codes, 32 locally mapped forecast-zone codes, and eight SAME codes are accepted. Set a contact identifier you consent to share with NWS as part of its HTTP User-Agent. Never share your configured files publicly. Set `outputs` to an array of specific sink names from `pactl list short sinks`, or leave empty for all eligible physical local audio outputs; no remote/virtual destinations, muted or zero-volume devices, or explicitly unavailable ports. HDMI/DP outputs additionally require an exact ALSA PCM address and connected jack/valid ELD metadata; unproven display routes are excluded. Actual monitor speaker presence and audibility still require human verification. Verify each intended route is physically audible.


The package includes the exact Apache-2.0 licensed AOSP CellBroadcastReceiver `default_tone.ogg` recording, installed privately as `alarm.ogg` and checked against its fixed SHA-256. No synthesis, retiming, gain modification, or reconstruction is performed. Its playback path requires a fresh, actual NWS HTTPS alert for the configured county, immediate observed or likely life-threatening hazard, the [NWS documented WEA warning types](https://www.weather.gov/wrn/wea) and applicable impact tags, and no CMAS block. The [NWS CAP WEA handling documentation](https://www.weather.gov/documentation/tb-alerts-CAP-Supporting-360-Character-and-Spanish-WEA) identifies WEAHandling as optional: absence alone does not suppress an otherwise qualifying real warning. Explicit incompatible, contradictory, malformed or blocked routing metadata is rejected. This is a local event qualification policy, not proof of actual WEA dissemination or legal authorization. It is not an official WEA receiver or certification of authorized use. Do not play or repurpose that recording for testing. Laws and policies governing attention signals are distinct from copyright licensing.

The separate ordinary KDE Ocean desktop-sound `diagnostic.wav` is CC-BY-SA 4.0 licensed and hash-checked. It is used only by the explicitly labeled non-emergency diagnostic, which cannot select the official file. Neither file is user-selectable in this candidate. The package installs both files with safe private permissions; do not alter or substitute them.

### Local setup test
Stop any existing instance before testing. With headphones at a comfortable volume and other media playing if desired, run:
```sh
~/.local/bin/nws-alert --test-audio "$(realpath ~/.config/nws-alert)"
```
This mode does not contact NWS or simulate a real warning. It plays only the separate fixed ordinary diagnostic sound through the same selected-device routing path, with a clearly labeled terminal diagnostic. It never mutes or changes any other audio stream and yields if an independent alarm appears (or the audio graph is unavailable). This prevents interfering with genuine warnings from another alert service. Check every intended physical device by hearing the ordinary diagnostic; this does not establish official-signal audibility. The diagnostic does not exercise genuine-warning audio exclusivity; competing audio can mask a diagnostic. Test in a quiet setting at a comfortable listening volume. Recheck after changes to audio hardware, Bluetooth mode, desktop or volume. A successful graph validation is not proof of audibility. Stop if uncomfortable. A muted endpoint is deliberately not overridden.

For the optional visual-only preview, run `~/.local/bin/nws-alert-visual --silent-diagnostic` (clearly marked, 12 seconds, no alarm). Test every monitor and your actual fullscreen/game configuration. KDE layer-shell behavior may differ depending on compositor settings, lock screen, fullscreen modes, and monitor availability. Neither notification display nor DND bypass is guaranteed.

### Enable full-screen visual delivery (optional)
The helper uses a private activation manifest linking it to the exact installed source executable. After the silent check succeeds:
```sh
python - <<'PY'
import os, json, hashlib
from pathlib import Path
root=Path.home()
base=root/'.config/nws-alert'
src=root/'.local/bin/nws-alert'
vis=root/'.local/bin/nws-alert-visual'
digest=lambda p: hashlib.sha256(p.read_bytes()).hexdigest()
data={'enabled':True,'scope':'verified-actual-warning-visual-only','binary':str(vis.resolve()),'visual_sha256':digest(vis),'source_sha256':digest(src)}
fd=os.open(base/'visual-enable.json',os.O_WRONLY|os.O_CREAT|os.O_EXCL,0o600)
with os.fdopen(fd,'w') as f: json.dump(data,f)
PY
```
Recreate the manifest after replacing either binary; remove it to disable the visual helper. Both audio and visual require the documented qualifying warning types and applicable impact tags; missing optional WEAHandling is accepted while explicitly incompatible or blocked routing is rejected. They expire or clear upon a validated cancellation or qualifying update. The helper is intentionally not an official WEA receiver.

### Install, health checks, rollback
```sh
install -Dm644 systemd/nws-alert.service "$HOME/.config/systemd/user/nws-alert.service"
systemctl --user daemon-reload
systemctl --user enable --now nws-alert.service
systemctl --user status nws-alert.service
journalctl --user -u nws-alert.service -n 50
```
**Health check limitation:** `systemctl --user status` and `journalctl` confirm process state and may report failures, but this preview does not currently expose a positive first-accepted NWS receipt or last-success status. A running service is not proof that it has received and validated a fresh alert feed. The first successful receipt is processed internally; when no qualifying alert exists, no audible or visual signal is expected. Do not start a second poller or create a fake warning to test receipt delivery. Keep independent official alerts enabled; treat accepted-feed verification as an outstanding release gate.

You can run manually with `~/.local/bin/nws-alert --run "$(realpath ~/.config/nws-alert)"`, but never run both instances. A private lock prevents duplicate instances sharing the config directory. One active request is attempted every 30 seconds, with 429 Retry-After honored and fallback exponential backoff (60–300 seconds); no API key. The feed is not a guaranteed real-time push service. The service refuses stale/malformed responses, redirects, unverified emergency records, and responses that do not match configured geocode, current effective interval, severity/urgency/certainty and supported hazard types. Watches and advisories do not play the alarm; severe thunderstorm requires Destructive impact, and flash flood requires Considerable/Catastrophic impact. This is an intentionally scoped filter, not all possible emergency alerts.

To stop and roll back: `systemctl --user disable --now nws-alert.service`. If interruption leaves software-muted competing streams, run `~/.local/bin/nws-alert --restore-audio "$(realpath ~/.config/nws-alert)"` while stopped and inspect the mixer. Recovery only attempts restoration for same matching stream identities recorded by the program. Stop the service before replacing binaries, and retain prior known-good versions privately. Remove the service file and executable if uninstalling; retain config only if wanted. Always keep another independent warning channel enabled.

## Privacy and release status
During setup, only requests for the public national catalog are sent to weather.gov; the entered county is matched locally. During normal operation, configured zones and contact are sent to the official NWS HTTPS API. No website telemetry, external feed, account credentials or raw CAP data are exported. Local logs contain operational status; the private configuration and dedup/mute recovery state may include sensitive details and should never be committed. The source and installable package are developer-preview candidates. The project source is licensed under MIT; see LICENSE. Dependency license terms remain applicable. This is a developer preview, not a certified or field-validated warning product. See RELEASE-CHECKLIST.md for the remaining field-testing and stable-release gates.

Reference documentation: [NWS API](https://www.weather.gov/documentation/services-web-api), [NWS alerts](https://www.weather.gov/alerts), [FCC WEA](https://www.fcc.gov/consumers/guides/wireless-emergency-alerts-wea), [FCC emergency tone rules](https://www.fcc.gov/enforcement/areas/misuse-eas-sound). This project is independent, not affiliated with or endorsed by NWS/FCC. It makes no legal compliance certification.
