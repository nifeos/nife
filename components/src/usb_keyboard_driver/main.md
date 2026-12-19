# BUGS

- **At most eight hubs** at once, and five deep, the most a route names. A hub found with no
  device page to spare is refused, so the last page is always free for a keyboard. `SET_HUB_DEPTH`
  refuses a USB 3 hub at five route tiers, whose depth field names 0 to 4.
- **A USB 3 hub's status endpoint gets zero max burst**: the USB host crate's `Hub` does not
  expose the endpoint companion's `bMaxBurst`.
- **A hub with a translator per port runs with one** (alternate setting 0), which serves a
  keyboard and only shares the translator's time between ports.
- **One keyboard.** The first found is served; a second is ignored until the first is unplugged.
  A device that arrives on a hub port while a keyboard is served has its port disabled, and one
  already present when the keyboard leaves is not looked at until it is replugged.
- **A failed hub port bring-up** tears down the software state below it and leaves the port
  quiet. A USB 2.0 port clears `PORT_ENABLE`. A USB 3 port whose link trained (`U0`, `U1` or `U2`)
  goes to `U3`, and any other link state stays as it is. A replug raises a change and brings a
  failed USB 3 port up again. A hub port the hub or the driver disabled, or that lost power, is
  not tried again until it, or the hub, is replugged. A hub whose interrupt endpoint cannot be
  recovered is likewise ignored until it is replugged.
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
