**The recovery step (P1-1), read-only.** Identifies the card, reads `reference.len()` bytes from
`logical_block_address` with the working settings, then makes the same multi-block read
(`CMD18`) fail in its data phase, puts the working settings back, asks the card its state with
`CMD13`, and reads the blocks again into `read_again` to compare.

**The injection** is a data read timeout of one card clock ([`INJECTED_TIMEOUT`] in
[`TIMEOUT_REGISTER`]). A card takes far longer than one clock to start sending a block, so the
controller reports a data read timeout (`DRTO`) before any data, which the driver returns as
`DataTimeout`. It was chosen over the alternatives because it needs no hand at the board, sends
no command that writes, and does not depend on this board's clock: pulling the card needs a
person, a card clock too fast for the bus fails with a CRC error only on some cards, and a forced
CRC error has no register. A `CMD18` is open-ended, so a card the driver does not stop stays in
the sending-data state (`data`), and the `CMD13` that follows tells the two apart. The response
timeout is left as it was, so the driver's own `CMD12` is answered normally.

# Errors

[`RecoveryStepFailure`], before anything was injected.
