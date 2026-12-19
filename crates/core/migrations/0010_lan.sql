-- Crewline schema step 10: the local network (L1; plan, sections 2.7, 4 and D17). The lan engine only.
-- Not here on purpose: hosted_by comes with the server slice's step 4, and
-- the lock (its value is the reason: moved / made_local / relocated /
-- superseded) with moved_to and locked_at with the moves slice's step 5.
-- Every column is nullable or has a constant default, so the shared
-- instance insert keeps working.

-- Sealed by "Move this team to a server" (2.6, 9.6): when, and the last seq.
ALTER TABLE instance ADD COLUMN sealed_at TEXT;
ALTER TABLE instance ADD COLUMN sealed_seq INTEGER;
-- The desktop host's owner, the one person the loopback listener acts as.
ALTER TABLE instance ADD COLUMN host_user_id TEXT;
-- off | on | paused; checked in code, no CHECK.
ALTER TABLE instance ADD COLUMN sharing TEXT NOT NULL DEFAULT 'off';
-- While paused: owner ("Pause sharing", waits for "Resume sharing") or
-- network (not an approved network; resumes by itself).
ALTER TABLE instance ADD COLUMN sharing_paused_by TEXT;
-- JSON array of {gateway_ip, gateway_mac, label, approved_at}.
ALTER TABLE instance ADD COLUMN approved_networks TEXT NOT NULL DEFAULT '[]';
-- The fixed port this install shares on, once chosen.
ALTER TABLE instance ADD COLUMN lan_port INTEGER;
-- JSON {allow_cgnat, extra_interfaces}: 100.64/10 and the VPN, virtual or
-- container adapters the owner added.
ALTER TABLE instance ADD COLUMN lan_share_options TEXT NOT NULL DEFAULT '{}';
-- The highest epoch counter this host has seen or been shown, for "This
-- computer is the host" (2.7).
ALTER TABLE instance ADD COLUMN highest_epoch_seen INTEGER NOT NULL DEFAULT 0;
-- The verified signed hello that superseded this host (lock = superseded),
-- kept as the reason's proof.
ALTER TABLE instance ADD COLUMN lock_proof TEXT;
-- Whether adverts may carry the workspace name (the whole LAN reads TXT).
ALTER TABLE instance ADD COLUMN advertise_name INTEGER NOT NULL DEFAULT 0;
