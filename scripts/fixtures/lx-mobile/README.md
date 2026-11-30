# LX mobile reference fixture

Unmodified test-only reference files from https://github.com/WalnutBai/lx-lxwalnut-music-mobile
at commit `ad1ecfed2c19ea88da2d06ba879c6ba7d6ff470e`:

- `user-api-preload.js`: `android/app/src/main/assets/script/user-api-preload.js`
- `QuickJS.java`: `android/app/src/main/java/com/lxwalnut/music/mobile/userApi/QuickJS.java`
- `AES.java`, `RSA.java`: `android/app/src/main/java/com/lxwalnut/music/mobile/crypto/`
- `LICENSE`: upstream Apache License 2.0, retained verbatim. No root NOTICE file exists in this checkout.

Preload SHA-256: `6ce27cb1fa23f68e952280c5ef69f97166b57795d740b79abfed68379a0ec2ea`.
The preload executes without rewriting under Node's isolated VM as an independent JS oracle.
The adapter executes through the actual Rust/QuickJS stdio runtime. CI needs no sibling checkout.
`rsa-public.pem` is a generated test-only 1024-bit public key; no private key is stored or required.

The oracle's bridge reproduces the inspected Java wrappers using Node crypto and scripted HTTP responses.
It preserves Java signed-byte base64 decoding, UTF-8 encoding with '?' for unpaired surrogates,
URLDecoder decoding before MD5, CBC IV zero padding/truncation, JCE `AES` default ECB/PKCS5Padding,
and RSA/ECB/NoPadding with modulus-size left padding. Java failures return an empty base64 string.
These valid-input crypto vectors do not replace an Android/JCE device test; Android provider-specific
invalid-key or malformed-base64 exception details are deliberately not asserted.
HTTP oracle delivery is deterministic bridge injection, while adapter cancellation is checked against
a local HTTP server and real socket closure. Tests use no external service or private user source.

`mobile-adapter-before-desktop-identity.js` is the immutable local adapter fixture
used to verify safe refresh of installed wrappers. Its LF SHA-256 is
`34962af04ffb79000099b4a4e5b63d6852aa3d4fcb4f0c3d1e7a9043a4ef4cb3`.
The mobile oracle retains `lx.env = "mobile"`; comparison explicitly permits the
adapter's intentional `desktop` identity while checking the remaining behavior.
