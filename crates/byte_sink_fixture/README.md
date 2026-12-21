# byte_sink_fixture

Test data for the byte-sink contract, in one place so the programs that touch it agree. It holds the
bytes an indifferent writer writes, the name of the file a file sink writes them into, and the
sentinels a sink and a writer report. `no_std`. Its one dependency is `moho_abi`, whose
`byte_sink::SendError` it reports. It stays in nife and is not published.

It is not a wire contract; the framing is in `moho_abi::byte_sink`.

## EXAMPLES

```rust
use moho_abi::byte_sink::SendError;
use byte_sink_fixture::code;

assert_ne!(code(Err(SendError::Gone)), code(Err(SendError::NoSink)));
```

## What is proven

Nothing is proven. A test checks that the three report codes differ.

## BUGS

- None known.

## Minimum Rust version

Rust 1.88.

## License

Licensed under either of MIT (LICENSE-MIT) or Apache-2.0 (LICENSE-APACHE), at your option.
