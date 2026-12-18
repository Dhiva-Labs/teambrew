# L1 spikes: a LAN listener and multicast in the strict snap (not run)

**Questions (open questions 16 and 26):** can the strict snap bind the LAN
listener on private addresses, and can mdns-sd multicast from it?

**Not run:** no snap was built in this wave (no system packages or snapcraft
here). **Fallbacks:** if the listener cannot bind, the snap does not offer
"Share on my network" (sharing from the `.deb` only on Linux, D14); if
multicast fails, that package has no discovery, and links, QR codes and
typed addresses still work.
