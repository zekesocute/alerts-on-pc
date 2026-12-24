# Candidate release gates
- [x] Source snapshot, no private Git history or active configuration.
- [x] Exact official-tone synthesis and its reproduction test omitted.
- [x] No website feed/output; no account credentials or personal locality.
- [x] Verified offline Rust tests and visual helper compilation.
- [x] Owner selected MIT for the project source.
- [ ] Review all third-party binary redistribution obligations before shipping binaries.
- [ ] Independent clean-machine install and end-to-end tests using an ordinary local non-emergency source file.
- [ ] Physical listening test on all opted-in hardware at safe volume; playback contention and restoration checks, including process failure.
- [ ] Review NWS API policies and confirm production hazard/geocode/dedup behavior under representative official alerts without issuing more than allowed requests.
- [ ] Verify actual Linux Wayland/game/DND behavior; document failure cases and monitoring.
- [ ] Windows native port, separate tests and installation path before Windows support is advertised.
- [x] Owner approved publication to the new clean source repository; no private repository history.

- [x] Location setup can resolve official county/forecast-zone catalog with an explicit choice and private non-overwriting config.
- [ ] Verify guided interactive setup on a clean installation with network access; ensure the chosen county and zones are correct.
- [x] County-only query tested; county polygon warnings and non-polygon watches retained, intersecting forecast zones included, unrelated/contradictory geocodes rejected.
- [x] Setup audio diagnostics perform no stream muting or restoration and yield to other Alarm-role streams; fixture tests cover foreign and concurrent diagnostic alarms.
- [ ] Test the configured non-imitative local WAV on actual selected output hardware, without disabling independent alerts. This diagnostic does not certify genuine-warning exclusivity.

- [x] Exact AOSP recording hash validated without playback; genuine-warning path rechecks current documented WEA-type eligibility, optional metadata consistency and expiry before any playback spawn.
- [x] Diagnostic is restricted to an independently hash-pinned ordinary KDE sound, not the AOSP asset. Other alarm streams are never competitors for audio muting.
- [ ] Independent legal review of real emergency use; copyright license does not establish authority to use WEA attention signal.

- [x] Physical HDMI/DP selection now requires exact per-PCM connected jack and valid ELD; phantom paths are excluded and the user-selected allowlist remains intact.
