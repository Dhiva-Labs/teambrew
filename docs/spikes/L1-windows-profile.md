# L1 spike 17: the Windows network profile and approved networks (not run)

**Question:** can Rust read each interface's Windows network profile
(Public / Private / Domain), the default gateway and its hardware address,
without admin rights?

**Not run:** no Windows machine was available. `net.rs` has the Windows
parts behind `cfg(windows)`, returning a clear "not built yet (not
verified)" error; the core crate does not build on Windows yet (it uses
`std::os::unix` elsewhere).

**Plan for the code:** `GetAdaptersAddresses` (interfaces and addresses),
`GetIpForwardTable2` and `GetIpNetTable2` (gateway and its MAC; likely
readable without admin), `INetworkListManager` / `INetworkConnection` for
each network's category. **Fallback if per-interface profiles cannot be
read:** warn every time sharing starts or resumes (plan 2.7 step 9).
