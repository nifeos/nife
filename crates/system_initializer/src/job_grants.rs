//! **The capabilities a job is granted beyond its endowment**: its directory and sync-only grants,
//! the window and caretaker behind them, and its installer and catalog parts.
//!
//! A sibling file of [`spawn_loop`](crate::spawn_loop), holding one concern of the spawn service's
//! implementation, not a child module for the reason that module's header gives.
//!
//! Name: provisional, minted 2026-12-17 (UTC) by lane/4973-spawn-loop-decomposition.

use super::*;

impl Service<'_> {
    /// **The installer endpoint and the catalog page a job gets**, and whether either failed: a
    /// line that asked to act within an approval gets the same endpoint badged with that
    /// approval's id, minted for the name here so the store's file is found per request. The
    /// owner's console alone places it, as the plain one is (milestone 911 (scripted installs
    /// grant only what the owner's approval file allows)).
    pub(super) fn installer_endpoint(
        &mut self,
        req: &Request,
        job: &Resolved,
        manifest: Option<moho_abi::grant::Manifest>,
        region: Option<u64>,
        (std_layout, wants_installer): (bool, bool),
        label: u64,
    ) -> PackageParts {
        let delegated = job
            .within_len
            .map(|len| self.spawn.approval_id_for(&job.within[..len]));
        self.package_parts(
            req,
            manifest,
            region,
            (std_layout, wants_installer),
            label,
            delegated,
        )
    }

    /// Make a package manager's installer endpoint and reply endpoint, and its copy of the
    /// image's catalog, each only when its manifest declares it; and say whether either failed.
    /// The installer is placed only for the owner's console, in the `std` layout (§270 (a package
    /// manager holds an installer endpoint, not the spawn endpoint)); `answer` refuses a child's
    /// request first. See `nifeos/record:notes/system-initializer/the-spawn-service.md`.
    fn package_parts(
        &mut self,
        req: &Request,
        manifest: Option<moho_abi::grant::Manifest>,
        region: Option<u64>,
        (std_layout, wants_installer): (bool, bool),
        label: u64,
        delegated: Option<u64>,
    ) -> PackageParts {
        let Channels {
            own_ut, spawn_ep, ..
        } = self.c;
        let wants_catalog = manifest.is_some_and(|m| m.catalog);
        let (installer, catalog_page) = match (std_layout, region) {
            (true, Some(r)) => package_manager_parts(
                r,
                (
                    wants_installer && req.badge == 0 && self.spawn.has_reply_room(),
                    wants_catalog,
                ),
                (spawn_ep, label),
                own_ut,
                self.c.catalog,
                delegated,
            ),
            _ => (None, None),
        };
        let installer_failed = wants_installer && installer.is_none();
        let catalog_failed = wants_catalog && catalog_page.is_none();
        (installer, catalog_page, installer_failed, catalog_failed)
    }

    /// **The capability a directory grant hands the job**: the file server's badged endpoint when
    /// it binds the directory itself, or a caretaker over the bound or plain channel otherwise.
    /// `None` when the grant asked for one and none could be built. Split out of
    /// [`Self::wire_directory`], which picks the channel this narrows.
    fn narrow(
        (own_ut, care): (u64, &Caretakers),
        directory_grant: bool,
        (bound, channel): (Option<Fs>, Option<Fs>),
        (region, grant, page): (Option<u64>, Option<GrantWords>, Option<&ShellGrant>),
        manifest: Option<moho_abi::grant::Manifest>,
    ) -> Option<u64> {
        if let Some(b) = bound {
            match (page.filter(|p| p.is_set()), region, grant) {
                // The job holds the file server's own endpoint, badged and bound: no caretaker.
                // That is a whole directory, and also the index store, whose job sent no page.
                (None, ..) => Some(b.ep),
                // **A set of names is served over the bound channel**: the badge is bound to the
                // whole directory and the set is what narrows it, so `fs_nameset_caretaker` sits
                // between, its page naming no directory, which tells it the bound root is its
                // directory and there is nothing to descend into.
                (Some(p), Some(r), Some((care_words, _))) => {
                    build_grant(own_ut, r, b, care, care_words, (b"", p.set()), manifest)
                }
                _ => None,
            }
        } else if directory_grant {
            match (region, channel, grant, page) {
                (Some(r), Some(ch), Some((care_words, _)), Some(p)) => build_grant(
                    own_ut,
                    r,
                    ch,
                    care,
                    care_words,
                    (p.name(), p.set()),
                    manifest,
                ),
                _ => None,
            }
        } else {
            None
        }
    }

    /// Wire a normal job's directory grant and sync-only grant: take its label and window, bind a
    /// badge where the server enforces grants itself or build a caretaker otherwise, and say whether
    /// a declared grant failed. The window is held until the job's reap. See
    /// `nifeos/record:notes/system-initializer/the-spawn-service.md`, "A normal job's region and grants".
    pub(super) fn wire_directory(
        &mut self,
        req: &Request,
        manifest: Option<moho_abi::grant::Manifest>,
        region: Option<u64>,
        label: u64,
        (wants_sync, store): (bool, Option<ActivationGrant>),
    ) -> DirWiring {
        let Channels {
            own_ut, fs, disk, ..
        } = self.c;
        let Request {
            wiring,
            grant,
            grant_seen,
            ..
        } = *req;
        // **The grant's page, read once**: the directory's name and the set. A page that does not
        // decode, or whose set disagrees with `NAMESET_BIT`, leaves the grant unbuilt, and the
        // spawn is refused below.
        let page = grant_seen
            .and_then(ShellGrant::read)
            .filter(|p| p.is_set() == wiring.nameset);
        // A grant in the second mounted tree is a caretaker over its own pool, never a bound badge:
        // that server enforces no subtree.
        if let (true, Some((care_words, _)), Some(tree), Some(p)) =
            (wiring.directory_grant, grant, disk, page.as_ref())
            && let Some(rest) = spawn_protocol::in_mounted_tree(p.name())
        {
            return self.wire_mounted(
                manifest,
                region,
                tree,
                (care_words, rest, p.set()),
                (label, wants_sync),
            );
        }
        let spawn = &mut self.spawn;
        // Only a server that enforces bindings itself can bind the index store: its path is longer
        // than a caretaker's name.
        let index_store = !wiring.directory_grant && self.fs_scoped && store.is_some();
        // A sync-only grant takes a window too, bound sync-only and held until the reap.
        let window = if (wiring.directory_grant || wants_sync || index_store) && fs.is_some() {
            spawn.until_reaped(|s| s.windows.take(label))
        } else {
            None
        };
        let bound = match (index_store, fs, store, window) {
            (true, Some(f), Some(store), Some(w)) => bound_index_store(
                f,
                (&mut spawn.windows, w),
                own_ut,
                &mut self.fs_mapped,
                store,
            ),
            _ => None,
        };
        let bound = match (
            wiring.directory_grant && self.fs_scoped,
            fs,
            grant,
            window,
            page.as_ref(),
        ) {
            _ if bound.is_some() => bound,
            (true, Some(f), Some((care_words, _)), Some(w), Some(p)) => bind_directory(
                f,
                (&mut spawn.windows, w),
                (own_ut, &mut self.fs_mapped),
                (care_words, p),
            ),
            _ => None,
        };
        let channel = match (bound, fs, window) {
            (Some(b), ..) => Some(b),
            (None, Some(f), Some(w)) if wiring.directory_grant => {
                job_channel(f, w, own_ut, &mut self.fs_mapped)
            }
            _ => None,
        };
        let narrowed = Self::narrow(
            (own_ut, &self.care),
            wiring.directory_grant,
            (bound, channel),
            (region, grant, page.as_ref()),
            manifest,
        );
        // A directory grant that produced no capability refuses the spawn: a program told to act on
        // something and holding nothing is the one outcome this model must never trade away.
        let dir_failed = wiring.directory_grant && narrowed.is_none();
        // The window's badge bound by `file_system::Operation::BIND_SYNC`, so the server answers `SYNC` alone; no page,
        // since a sync carries no bytes. `reboot` must not start unable to sync when there is a
        // filesystem, and with none the slot is left empty.
        let sync_ep = match (wants_sync && self.fs_scoped, fs, window) {
            (true, Some(f), Some(w)) => {
                bind_sync_only(f, &mut spawn.windows, w, own_ut, &mut self.fs_mapped)
            }
            _ => None,
        };
        let sync_failed = wants_sync && fs.is_some() && sync_ep.is_none();
        DirWiring {
            label,
            window,
            channel,
            narrowed,
            dir_failed,
            sync_ep,
            sync_failed,
            // The sources page goes with the store alone, not with `activation/`.
            index_store: matches!(store, Some(ActivationGrant::IndexStore(_))) && bound.is_some(),
            mounted: false,
        }
    }

    /// [`Service::wire_directory`] for a grant in the second mounted tree: the job's window of the
    /// disk tree's pool, the disk tree's endpoint badged with it, and a caretaker over that.
    fn wire_mounted(
        &mut self,
        manifest: Option<moho_abi::grant::Manifest>,
        region: Option<u64>,
        tree: Fs,
        (care_words, name, set): ((u64, u64, u64), &[u8], &[u8]),
        (label, wants_sync): (u64, bool),
    ) -> DirWiring {
        let own_ut = self.c.own_ut;
        let window = self.spawn.until_reaped(|s| s.disk_windows.take(label));
        let channel =
            window.and_then(|w| mounted_job_channel(tree, w, own_ut, &mut self.disk_mapped));
        let narrowed = match (region, channel) {
            (Some(r), Some(ch)) => {
                build_grant(own_ut, r, ch, &self.care, care_words, (name, set), manifest)
            }
            _ => None,
        };
        DirWiring {
            label,
            window,
            channel,
            dir_failed: narrowed.is_none(),
            narrowed,
            sync_ep: None,
            // A program that must be able to sync is not started without it, as on the first tree.
            sync_failed: wants_sync && self.c.fs.is_some(),
            index_store: false,
            mounted: true,
        }
    }
}
