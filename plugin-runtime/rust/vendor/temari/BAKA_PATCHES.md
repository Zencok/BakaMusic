# Temari provenance

Source: Temari at 85c67622adb339142a1dc22841a09e0b81373694 (0.3.1).
MIT license retained. Only src and LICENSE are vendored; no prebuilt libraries.
Manifest builds rlib only. Network/template validation and lifecycle belong to baka-proxy.

The standalone `ffi` module is not compiled: Baka uses the in-process Rust API and its own lifecycle.
Trailing blank lines at the end of template.rs are normalized; algorithm source is unchanged.
