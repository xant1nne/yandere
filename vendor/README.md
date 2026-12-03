# Historical TLS patches

These sources and their licenses are retained for provenance. The yandere
workspace no longer patches parking_lot or parking_lot_core: the Windows loader
initializes PE static TLS, CRT state and unwind information. Cargo uses the
upstream registry versions recorded in Cargo.lock.
