//! What a manifest declares that no command line can, and the check that holds a request to its
//! ceiling.
//!
//! Name: provisional, minted 2026-12-16 (UTC) by lane/4882-wants-at-root.

use super::*;

/// The authorities a manifest declares that nothing on a command line can designate.
#[derive(Clone, Copy)]
pub(crate) struct Wants {
    pub(crate) clock: bool,
    pub(crate) domain: bool,
    pub(crate) config: bool,
    pub(crate) entropy: bool,
    pub(crate) network: bool,
    pub(crate) machine: bool,
    pub(crate) reboot: bool,
    pub(crate) sync: bool,
    pub(crate) console_input: bool,
}

impl Wants {
    /// Read each declaration from the program's own manifest, never from the request: a person
    /// designates none of these, so no bit on the wire carries them. See
    /// nifeos/record:notes/system-initializer/the-spawn-service.md, "What a manifest declares that no command line can".
    pub(crate) fn of(manifest: Option<moho_abi::grant::Manifest>) -> Wants {
        Wants {
            clock: manifest.is_some_and(|m| m.clock),
            domain: manifest.is_some_and(|m| m.domain),
            config: manifest.is_some_and(|m| m.configuration),
            entropy: manifest.is_some_and(|m| m.entropy),
            network: manifest.is_some_and(|m| m.network),
            machine: manifest.is_some_and(|m| m.machine_statistics),
            // `program_table::image_can_carry` keeps this off every image, so only the built-in `reboot`.
            reboot: manifest.is_some_and(|m| m.reboot),
            sync: manifest.is_some_and(|m| m.sync),
            console_input: manifest.is_some_and(|m| m.console_input),
        }
    }

    /// **The first service authority these declare and `passed` does not hold, as the word that
    /// refuses it to a child** (milestone 52 (subshells without `fork`)), or `None` when they
    /// declare none outside the set. `passed` is a pass set ([`spawn_protocol::PASSABLE`]'s
    /// bits), and this runs for every request against [`spawn_protocol::pass_ceiling`]'s answer.
    /// The machine page is not among them: the requesting shell delegates it, and a child holds
    /// none to send. The owner's console's own parts are refused in `answer` by
    /// [`spawn_protocol::owners_console_refusal`], each with its own word.
    pub(crate) const fn not_passed(self, passed: u64) -> Option<u64> {
        let refusals = [
            (self.clock, spawn_protocol::SPAWN_CLOCK_NOT_PASSED),
            (self.domain, spawn_protocol::SPAWN_DOMAIN_NOT_PASSED),
            (self.config, spawn_protocol::SPAWN_CONFIGURATION_NOT_PASSED),
            (self.entropy, spawn_protocol::SPAWN_ENTROPY_NOT_PASSED),
            (self.network, spawn_protocol::SPAWN_NETWORK_NOT_PASSED),
            (self.reboot, spawn_protocol::SPAWN_REBOOT_NOT_PASSED),
            (self.sync, spawn_protocol::SPAWN_SYNC_NOT_PASSED),
        ];
        let mut i = 0;
        while i < refusals.len() {
            if refusals[i].0 && spawn_protocol::pass_bit(refusals[i].1) & passed == 0 {
                return Some(refusals[i].1);
            }
            i += 1;
        }
        None
    }
}
