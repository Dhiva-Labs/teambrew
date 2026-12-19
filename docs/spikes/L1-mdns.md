# L1/L2 spike: mdns-sd beside Avahi

**Question (plan L2 spikes, open question 26, Linux part):** do mdns-sd's
advertise and browse work between two processes on one machine while Avahi
runs?

**Result: passes on Linux.** mdns-sd 0.22.0, 2026-12-18, Ubuntu with
`avahi-daemon` active (and adb's own mDNS listener on 5353 as well). Both
processes were limited to the Wi-Fi interface (`wlp41s0`), as the engine
limits them to the approved network's interface.

| Run | Result |
|---|---|
| Process 1 advertises `_crewline._tcp` (id `db81f3e01a1c`, port 47226); process 2 browses 6 s | found, TXT `id`, `ca`, `v` read back, address 192.168.0.126 |
| Two advertisers with the same instance id (ports 47226 and 47227) and one browser | both found; `discovery::classify` reports the second as `SameInstanceElsewhere` |
| Avahi afterwards | still active |

Commands (`crates/core/examples/lan_spike.rs`):

```bash
lan_spike advertise 0193f9a0-7b2c-7def-8abc-0123456789ab 47226 14 wlp41s0 &
lan_spike browse 6 wlp41s0
```

## Notes

- The TXT records carry only the short id (12 hex digits of the SHA-256 of
  the instance_id), the first 16 hex digits of the CA's SHA-256 and the
  protocol version. The workspace name only with `instance.advertise_name`.
- The adverts went out on the real Wi-Fi for about 15 s each.
- Not run: the strict snap ([L1-strict-snap.md](L1-strict-snap.md)), and
  Windows (DnsServiceRegister against mdns-sd's own responder) — no Windows
  machine here.
- Whether Avahi's own browser (`avahi-browse`) lists the advert was not
  checked: `avahi-utils` is not installed and no packages were added.
