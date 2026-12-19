# L1 spike: phone browsers and a user-installed name-constrained root (not run)

**Question (plan L1 "Name-constrained CAs"):** do Chrome, Firefox, Android
and iOS honour name constraints on a root the user installed, and how long
do phone browsers remember an accepted certificate warning?

**Not run.** No phone or desktop browser profile was used for this wave.
What is known from this wave: the CA is emitted correctly (critical, the
right subtrees) and rustls, OpenSSL and Node honour it
([L1-name-constraints.md](L1-name-constraints.md)).

**Fallback decision until it runs:** never offer "Install this team's
certificate"; browsers and phones get the click-through warning only
(plan 2.7). To run it: install `crewline tls export-ca` output on an
Android 12+ phone and an iPhone, open a leaf inside and a leaf outside the
constraints (`lan_spike serve ... --force example.com`), and note what each
browser does, then revisit an accepted warning daily for two weeks.
