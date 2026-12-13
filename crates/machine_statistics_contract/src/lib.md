**The machine statistics page: how the machine is doing, held as a capability rather than
ambient.**

One read-only page in which a kernel keeps its machine-wide counters: physical frames, and per
cpu the ticks spent busy and idle, the context switches, the interrupts taken and the run queue.
This crate is the one definition of where each word lives, so the kernel (the one writer) and
every reader agree through a dependency and not through a copy of the layout. The page is
granted to a program, never ambient.

Each word is an `AtomicU64` the writer updates in place, one writer per word, with relaxed
stores and no sequence counter. A reader loads the words one at a time, so **the words are not
consistent with each other**: a sum of busy and idle ticks may mix two instants. [`Snapshot`] is
one copy of the page taken once, and it carries that same limit. The design is deliberate. A reader that needs only each word's own value never waits for the
writer, and the page needs no lock a read-only mapping could not take.

# Layout

The page is [`PAGE_WORDS`] words of eight bytes: a header line of [`word::LINE_WORDS`] words, then
one such line per possible cpu. The header holds the magic at word 0, the frame size at 1, the
tick rate at 2, and the total and free frame counts at 3 and 4. Words 5 to 7 of the header and
words 6 and 7 of every cpu line are growth slots: the writer writes them zero and a reader
ignores them. Defining one, like any change a reader can see, raises [`VERSION`]'s breaking part
and re-mints [`MAGIC`]'s digit in one change. The page carries no version word: a reader's check
is the magic, whose digit is the breaking part.

The kernel writes the counters while readers read, so the page has no safe reader over its
bytes: [`Snapshot::read`] and [`atomic_word`] take a pointer to the page's [`PAGE_WORDS`] atomic
words, never an integer address, and [`Snapshot::read_mapped`] reads the page where a parent maps
it.

# BUGS

- The words are not consistent with each other, and no sequence counter lets a reader detect
  a torn read.
- Busy time is not split into user and system time.
- A sample's age is bounded by the writer's tick and not by the page: a counter the writer
  publishes once per tick is up to one tick old, and a parked cpu keeps its last sample.
- The line count is fixed at [`PROCESSOR_LINES`]; a machine with more cpus does not fit.
- There is no swap, page-cache or block I/O counter.
