**The host server's side of the USB transfer interface**
(`moho_abi::universal_serial_bus_transfer`, interface 27): the state the host server keeps for
one class driver, and every check it makes on what that driver writes, before anything reaches
the controller.

The class driver declares its slots once ([`TransferService::set_up`]). After that a request
names only a slot index and a length, and [`TransferService::doorbell`] checks each one against
the slot as declared: the index below the declared count, the slot idle, the length within the
slot's maximum. What it hands the host server ([`Submission`]) is an endpoint of the caller's,
and a range inside the window's data pages, by construction.

Every index and entry is read from the window once, into this module's own memory, before it
is checked, so a class driver that rewrites the window during a call changes nothing the check
saw ([`Window`]).

A stall halts the endpoint and cancels every other slot in flight on it, in the order they
were submitted ([`TransferService::complete`]). A request to a halted endpoint completes
cancelled at once, until the class driver clears the halt ([`TransferService::clear_halt`]).
Clearing a halt and selecting an alternate setting are host-server operations, never control
transfers a class driver makes; [`TransferService::control`] refuses both through
`ControlTransfer::admit`, which also refuses a vendor request unless the driver holds every
interface of the device.

This module decides; it moves nothing. The host server's program builds the controller's work
items from a [`Submission`], stops an endpoint for a cancelled slot, and reports each finished
transfer back through [`TransferService::complete`].

Prior art: FreeBSD's `usbd_transfer_setup` fixes every transfer's endpoint and buffer before
the first one starts, and `usbd_transfer_start` refuses a transfer that is already running, as
a busy slot is refused here. On a stall FreeBSD's `usbd_transfer_done` stops the pipe's queue
until the stall is cleared, and this module does the same, by cancelling. OpenBSD's `usbd_transfer`
keeps a pipe's queue running after a stall; this module does not.

# BUGS

Only [`Status::Stalled`] halts an endpoint here. On xHCI a babble or a transaction error halts
the endpoint too (xHCI 1.2 section 4.10.2), so after either one the next request on it fails
until the host server resets the endpoint. Which statuses halt, and whether they cancel the
queue as a stall does, is open for the host server program of milestone 859 (a USB mass-storage driver).
