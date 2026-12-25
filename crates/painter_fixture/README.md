# painter_fixture

The test picture that `painter` puts on the display, in one place so the program that paints it, the
kernel test and the host's scanout check agree. It holds the pixel at each coordinate, the digest the
right surface has, the first pixel that differs, and the status word `painter` reports. `no_std`. Its
one dependency is `driver_process_contract`, for the surface's size and the digest. It stays in nife and is
not published.

## EXAMPLES

```rust
use painter_fixture::{first_mismatch, pixel_at};

assert_eq!(first_mismatch(pixel_at), None);
assert_eq!(first_mismatch(|_| 0), Some(1));
```

## What is proven

Nothing is proven. The tests pin five pixels and check that a blank, filled, shifted or
one-pixel-wrong surface has another digest.

## BUGS

- None known.

## Minimum Rust version

The crate builds with nife's pinned toolchain and names no minimum.

## License

Licensed under either of MIT (LICENSE-MIT) or Apache-2.0 (LICENSE-APACHE), at your option.
