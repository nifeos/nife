//! **The endowment a spawn service gives a child**: the native layout's in-order slots, named
//! slots and mappings, and the `std` layout built from the same decisions.
//!
//! A sibling file of [`spawn_loop`](crate::spawn_loop), holding one concern of the spawn service's
//! implementation, not a child module for the reason that module's header gives.
//!
//! Name: provisional, minted 2026-12-17 (UTC) by lane/4973-spawn-loop-decomposition.

use super::*;

impl Service<'_> {
    /// Lay out a native child's endowment: its in-order slots, its named slots, and its mappings.
    /// Slot 0 is the output, or a directory grant's endpoint with the output at slot 1; then the
    /// clock, the configuration page, the source and the budget. See
    /// `nifeos/record:notes/system-initializer/the-child-layouts.md`, "The native layout".
    pub(super) fn native_endowment(
        &self,
        req: &Request,
        manifest: Option<moho_abi::grant::Manifest>,
        wants: &Wants,
        dir: &DirWiring,
        out: (u64, u64),
    ) -> NativeEndowment {
        let Channels {
            clock_page,
            config_page,
            ..
        } = self.c;
        let narrowed = dir.narrowed;
        // Sized for what the fields allow: two for a directory grant, one each for the rest.
        let mut capabilities = [out; 6];
        let mut n = 1usize;
        if let Some(dir_ep) = narrowed {
            capabilities[0] = (dir_ep, moho_abi::rights::WRITE);
            capabilities[1] = out;
            n = 2;
        }
        // The clock and configuration page come before the source and budget, so each is slot 1;
        // that holds only while no manifest declares one with an input (notes/pipes.md's BUGS).
        if wants.clock {
            capabilities[n] = (clock_page, moho_abi::rights::READ);
            n += 1;
        }
        if wants.config {
            capabilities[n] = (config_page, moho_abi::rights::READ);
            n += 1;
        }
        if let Some(src) = req.delegated.source {
            // `READ` only, so a pipe's reader cannot write back up its own input.
            capabilities[n] = (src, moho_abi::rights::READ);
            n += 1;
        }
        if let Some(b) = req.delegated.budget {
            // `SPEND_ONLY`, so nothing retyped from it can be lent (milestone 824 (a retype mints no
            // right its budget lacks)); a network holder lends the stack a page per socket from it.
            let rights = if wants.network {
                moho_abi::rights::ALL
            } else {
                moho_abi::rights::SPEND_ONLY
            };
            capabilities[n] = (b, rights);
            n += 1;
        }
        let (placed_buf, placed_n) = self.named_slots(req, manifest, wants, dir.sync_ep);
        let (map_buf, map_n) = self.native_maps(req, wants, dir);
        NativeEndowment {
            in_order: capabilities,
            n,
            placed_buf,
            placed_n,
            map_buf,
            map_n,
        }
    }

    /// Place a native child's named slots: the second stream, the domain, entropy, the network,
    /// the machine view, reboot, the board's power management integrated circuit (PMIC) route and sync, each where its manifest says and with the
    /// narrowest right that serves it. The slots and why each right is the one given are in
    /// `nifeos/record:notes/system-initializer/the-child-layouts.md`, "The native layout".
    fn named_slots(
        &self,
        req: &Request,
        manifest: Option<moho_abi::grant::Manifest>,
        wants: &Wants,
        sync_ep: Option<u64>,
    ) -> ([(u64, u64, u64); 10], usize) {
        let Channels {
            deaths,
            term_sink,
            entropy,
            network,
            reboot,
            power_management_chip_route,
            ..
        } = self.c;
        let diag_slot = manifest.and_then(|m| m.output.diagnostics_slot());
        // With no `2>` on the line the second stream goes to the terminal's own sink (§67 (a
        // program's second stream is a declaration, not a number)).
        let default_diag = term_sink.filter(|_| diag_slot.is_some());
        let mut placed_buf = [(0u64, 0u64, 0u64); 10];
        let mut placed_n = 0usize;
        if let (Some(ep), Some(slot)) = (req.delegated.diagnostics.or(default_diag), diag_slot) {
            placed_buf[placed_n] = (slot, ep, moho_abi::rights::WRITE);
            placed_n += 1;
        }
        if wants.domain {
            // `ENUMERATE` alone: `READ` would also grant `RECEIVE` and `REAP` on `deaths`. A held
            // job's domain is its shell's: the threads of the jobs that shell holds, itself among
            // them, since the progenitor's `deaths` holds none of them (milestone 933).
            let domain = req.delegated.held.map_or(deaths, |(_, exit)| exit);
            placed_buf[placed_n] = (
                moho_abi::grant::DOMAIN_SLOT,
                domain,
                moho_abi::rights::ENUMERATE,
            );
            placed_n += 1;
        }
        // `WRITE` alone, the right to `CALL`: `READ` would let it take another client's request,
        // and `GRANT` would let it hand the service on. The network's slot is narrowed the same way.
        if let (true, Some(ep)) = (wants.entropy, entropy) {
            placed_buf[placed_n] = (moho_abi::grant::ENTROPY_SLOT, ep, moho_abi::rights::WRITE);
            placed_n += 1;
        }
        if let (true, Some(ep)) = (wants.network, network) {
            placed_buf[placed_n] = (moho_abi::grant::NETWORK_SLOT, ep, moho_abi::rights::WRITE);
            placed_n += 1;
        }
        // The machine statistics page, `READ` alone.
        if let (true, Some(page)) = (wants.machine, req.delegated.machine_page) {
            placed_buf[placed_n] = (moho_abi::grant::MACHINE_SLOT, page, moho_abi::rights::READ);
            placed_n += 1;
        }
        // **The session ledger page, only where the shell passed it** (nifeos/nife#4824, fork 9a):
        // `READ` alone, and no manifest gates it, because the shell's pass list decides.
        if let Some(page) = req.delegated.ledger_page {
            placed_buf[placed_n] = (
                spawn_protocol::ledger_page::SLOT,
                page,
                moho_abi::rights::READ,
            );
            placed_n += 1;
        }
        // `WRITE` alone: the child can invoke the reboot object and cannot hand it on.
        if let (true, Some(r)) = (wants.reboot, reboot) {
            placed_buf[placed_n] = (moho_abi::grant::REBOOT_SLOT, r, moho_abi::rights::WRITE);
            placed_n += 1;
        }
        // `WRITE` alone, the right to `CALL` the route, under the same declaration: the route
        // restarts the board and does nothing else.
        if let (true, Some(route)) = (wants.reboot, power_management_chip_route) {
            placed_buf[placed_n] = (
                moho_abi::grant::POWER_MANAGEMENT_CHIP_ROUTE_SLOT,
                route,
                moho_abi::rights::WRITE,
            );
            placed_n += 1;
        }
        if let Some(f) = sync_ep {
            placed_buf[placed_n] = (moho_abi::grant::SYNC_SLOT, f, moho_abi::rights::WRITE);
            placed_n += 1;
        }
        (placed_buf, placed_n)
    }

    /// List the pages a native child maps: the directory grant's page, the clock, the
    /// configuration page and the machine statistics page, each only when it was asked for. Each is
    /// a page this process holds and only maps, so the child's reclaim leaves it alone.
    fn native_maps(
        &self,
        req: &Request,
        wants: &Wants,
        dir: &DirWiring,
    ) -> ([(u64, u64, u64); 5], usize) {
        let Channels {
            clock_page,
            config_page,
            ..
        } = self.c;
        let clock_map = [(
            CHILD_CLOCK_VA,
            clock_page,
            moho_abi::address_space::MAP_READ_ONLY,
        )];
        let config_map = [(
            CHILD_CONFIG_VA,
            config_page,
            moho_abi::address_space::MAP_READ_ONLY,
        )];
        // One page for program, caretaker and file server, sound because every request on both hops
        // is a blocking `CALL`: the program is parked in its own call while the caretaker uses it.
        let dir_map = [(
            FS_CLIENT_PAGE_VA,
            dir.channel.map_or(0, |f| f.page),
            moho_abi::address_space::MAP_READ_WRITE,
        )];
        let mut map_buf = [(0u64, 0u64, 0u64); 5];
        let mut map_n = 0usize;
        if dir.narrowed.is_some() {
            map_buf[map_n] = dir_map[0];
            map_n += 1;
        }
        if wants.clock {
            map_buf[map_n] = clock_map[0];
            map_n += 1;
        }
        if wants.config {
            map_buf[map_n] = config_map[0];
            map_n += 1;
        }
        if let (true, Some(page)) = (wants.machine, req.delegated.machine_page) {
            map_buf[map_n] = (
                moho_abi::machine_statistics::PAGE_VIRTUAL_ADDRESS.get(),
                page,
                moho_abi::address_space::MAP_READ_ONLY,
            );
            map_n += 1;
        }
        if let Some(page) = req.delegated.ledger_page {
            map_buf[map_n] = (
                ledger_page_contract::PAGE_VIRTUAL_ADDRESS,
                page,
                moho_abi::address_space::MAP_READ_ONLY,
            );
            map_n += 1;
        }
        (map_buf, map_n)
    }

    /// Lay out a `std` child's endowment in `region` from the same decisions the native one reads.
    pub(super) fn std_layout(
        &self,
        region: u64,
        out: (u64, u64),
        wants: &Wants,
        dir: &DirWiring,
        (args_page, installer, catalog_page, resolvers, index_sources, stdin, source): StdParts,
    ) -> StdLayout {
        let Channels {
            clock_page,
            config_page,
            entropy,
            network,
            ..
        } = self.c;
        StdLayout::new(
            region,
            out,
            StdGrants {
                dir: dir
                    .narrowed
                    .map(|ep| (ep, dir.channel.map_or(0, |f| f.page))),
                clock: wants.clock.then_some(clock_page),
                config: wants.config.then_some(config_page),
                entropy: entropy.filter(|_| wants.entropy),
                args: args_page,
                network: network.filter(|_| wants.network),
                installer,
                catalog: catalog_page,
                resolvers,
                index_sources,
                stdin,
                source,
            },
        )
    }
}
