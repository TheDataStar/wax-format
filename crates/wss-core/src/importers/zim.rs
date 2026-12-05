//! ZIM → pack, delegated whole to `zim2wax` (Track B B1).
//!
//! WSS adds nothing to the conversion itself on purpose: the box converts a
//! ZIM from a USB drive with the same code (decided 2026-11-15), so a ZIM
//! converted in WSS and on a box give the same pack, byte for byte, given the
//! same identity, timestamps and level. WSS's part is the recipe: it maps the
//! recipe onto `zim2wax`'s options and builds at level 19 (ADR-0003).
//!
//! A ZIM states its own name, version (from `Date`), languages and start
//! page, so a recipe that sets any of those for a ZIM is refused rather than
//! silently ignored.

use crate::progress::{Cancelled, Event, Observer, Phase};
use crate::recipe::Recipe;
use anyhow::{bail, Result};
use std::path::Path;

pub fn options(recipe: &Recipe) -> Result<zim2wax::ConvertOptions> {
    recipe.validate()?;
    let p = &recipe.pack;
    for (key, set) in [
        ("name", p.name.is_some()),
        ("version", p.version.is_some()),
        ("languages", p.languages.is_some()),
        ("entry_point", p.entry_point.is_some()),
        ("guest_accessible", p.guest_accessible.is_some()),
    ] {
        if set {
            bail!(
                "{key} cannot be set for a ZIM: the ZIM states it (Track B §20), and zim2wax \
                 derives it so a box converting the same ZIM gets the same pack. Remove it from \
                 the recipe."
            );
        }
    }
    let o = zim2wax::ConvertOptions {
        category: p.category.clone().unwrap_or_default(),
        min_ram_bytes: p.min_ram_bytes.unwrap_or_default(),
        min_storage_bytes: p.min_storage_bytes.unwrap_or_default(),
        arch: p.arch.clone().unwrap_or_default(),
        gpu: p.gpu.clone(),
        license_if_absent: p.license.clone(),
        attribution_if_absent: p.attribution.clone(),
        created_at: recipe.created_at(),
        archive_uuid: recipe.archive_uuid()?,
        sign_key: recipe.sign_key(),
        carry_dictionary_from: recipe.build.carry_dictionary_from.clone(),
        search_index: recipe.build.search_index,
        zstd_level: Some(recipe.build.zstd_level),
        video: recipe.video_shrink()?,
    };
    o.validate()?;
    Ok(o)
}

pub fn convert(zim: &Path, output: &Path, recipe: &Recipe) -> Result<zim2wax::ConvertReport> {
    zim2wax::convert(zim, output, &options(recipe)?)
}

/// [`convert`], with its steps told to `obs` and stopped when `obs` asks.
/// The same bytes either way: watching only reads counters.
pub fn convert_observed(zim: &Path, output: &Path, recipe: &Recipe, obs: &dyn Observer) -> Result<zim2wax::ConvertReport> {
    struct Bridge<'a>(&'a dyn Observer, std::sync::Mutex<Option<Phase>>);
    impl Bridge<'_> {
        fn phase(&self, p: Phase) {
            let mut last = self.1.lock().unwrap_or_else(|e| e.into_inner());
            if *last != Some(p) {
                *last = Some(p);
                self.0.event(Event::Phase { phase: p });
            }
        }
    }
    impl zim2wax::Watch for Bridge<'_> {
        fn step(&self, s: zim2wax::Step) {
            match s {
                zim2wax::Step::Planning { done, total } => {
                    self.phase(Phase::Reading);
                    self.0.event(Event::Read { done, total });
                }
                zim2wax::Step::Writing { done, total } => {
                    self.phase(Phase::Building);
                    self.0.event(Event::Built { written: done, total });
                }
                zim2wax::Step::Sampling | zim2wax::Step::Redirects | zim2wax::Step::Finishing => self.phase(Phase::Building),
            }
        }
        fn stop(&self) -> bool {
            self.0.cancelled()
        }
    }
    let bridge = Bridge(obs, std::sync::Mutex::new(None));
    match zim2wax::convert_watched(zim, output, &options(recipe)?, &bridge) {
        Err(e) if e.chain().any(|c| c.downcast_ref::<zim2wax::Stopped>().is_some()) => Err(Cancelled.into()),
        r => r,
    }
}
