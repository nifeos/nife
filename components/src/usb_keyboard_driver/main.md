# BUGS

- **At most eight hubs** at once, and five deep, the most a route names. A hub found with no
  device page to spare is refused, so the last page is always free for a keyboard.
- **A USB 3 hub at five route tiers is refused** by `SET_HUB_DEPTH`, whose depth field names 0
  to 4.
- **A USB 3 hub's status endpoint is configured with zero max burst**: the USB host crate's
  `Hub` does not expose the endpoint companion's `bMaxBurst`.
- **A disabled USB 3 port is never moved back to `ReceiveDetect`**, so it is not retried until
  it, or the hub, is replugged.
- **A hub with a translator per port runs with one** (alternate setting 0), which serves a
  keyboard and only shares the translator's time between ports.
- **One keyboard.** The first found is served; a second is ignored until the first is unplugged.
  A device that arrives on a hub port while a keyboard is served has its port disabled, and one
  already present when the keyboard leaves is not looked at until it is replugged.
- **A hub port the hub or the driver disabled, or that lost power,** is not tried again: its
  device is found when it, or the hub, is replugged. One failed port request is enough. A hub
  whose interrupt endpoint cannot be recovered is likewise ignored until it is replugged.
- **A hub that goes silent after resetting a port** can leave that port's device at address 0,
  since no hub is left to ask to disable it. A device enumerated next could share the address.
- **Hub power is not budgeted.** A bus-powered hub's ports are powered whatever they draw.
- **Caps Lock is the only lock key**, and its light the only one lit: the keymap has no keypad
  and the console no scroll lock.
- **A keyboard that never answers a lights request** keeps typing and shows no light until it is
  replugged. One that refuses it is asked again at each change.
- **Bring-up polls the event ring**, with bounds from the specification (nifeos/record:notes/usb.md).
  A wait that reaches its bound fails the step it was in; it never hangs.
- **A key pressed while a hub's ports are brought up is typed when that ends.** The driver takes
  no other work meanwhile, and the keyboard holds what does not fit in the reads queued.
- **Every changed hub port is served in turn**, a tenth of a second if empty and about four at
  most, so a hub that claims 255 unstable ports can hold up boot or typing for 17 minutes.
- **A slot the controller refuses to disable** has its page used again all the same.
- **A hub whose port status replies are refused** names the port again at each interval, and
  the driver asks again each time.
- **A lying controller can silence the keyboard.** A transfer event naming a TRB or a buffer
  this driver never queued is dropped without queuing a report buffer again, so a few of them
  use up the queue. It could do that anyway by staying silent.
