# caretaker_start_conventions

What a program that starts a caretaker and the caretaker it starts agree on, for the three
filesystem caretakers: the per-file grant, the name-set grant and the subtree grant. The file
protocol is `moho_abi::file_system`; this crate holds the words a starter hands a caretaker when it
starts it, which neither interface carries.

It is not published. The name is provisional.

## EXAMPLES

```rust
use caretaker_start_conventions::grant;

let specification = grant::specification(b"report.txt".len(), grant::rights::READ);
assert!(!grant::is_writable(specification));
```

## What is proven

Two Kani harnesses, `a_packed_name_comes_back_whole` and `the_name_set_walk_ends`, in
`src/verification.rs`, each with a falsification patch in `falsifications/`.

## What is here

- `grant`: the specification word, the packed name, and the page a name set rides on.
- `nameset`: the encoding of a set of names, one length byte, one flags byte, then the name.
- `file_grant`: the policy a per-file caretaker applies to each verb.
- `READY` and `DESCENT_REFUSED`: the two messages a caretaker sends before it serves.

## BUGS

- The crate name and the module names are provisional.
- A name set rides on a page mapped read-only into the caretaker, so a set that does not fit the page
  is refused at the planner, never truncated.

## Minimum Rust version

1.88.

## License

Licensed under either of Apache License, Version 2.0 or MIT license, at your option.
