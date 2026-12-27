//! Fractal structures of NBS songs.
//!
//! This crate builds on [`rsnbs`]: [`analysis`] decomposes the note plane
//! into translation equivalence classes, and [`layout`] arranges the notes into
//! projection layouts that [`litematica`] writes out.

#![warn(missing_docs)]
#![forbid(unsafe_code)]

#[cfg(test)]
mod tests;

pub mod analysis;
pub mod layout;
pub use litematica::knowledge::mc::{BlockEntity, BlockPos, BlockSize, BlockState};
pub use litematica::knowledge::nbt::{Compound, Value};
pub use playable::{Playable, Sound};

/// Redstone tick (10 t/s).
pub type RedStoneTick = rsnbs::types::Tick;
/// Game tick (20 t/s).
pub type GameTick = rsnbs::types::Tick;

pub mod playable {
    //! The note stream a layout takes: only what a note block can play.

    use rsnbs::note::{Instrument, Note, Tone};
    use rsnbs::song::Layer;
    use rsnbs::types::{LayerAnchor, Position, Tick};

    // TODO: Temporary AI implementation; callers should apply layers first so
    //       Playable only takes final notes. -kemiamu

    // TODO: The constraint is needed, but stream vs item type lacks factual support. -kemiamu

    /// The playable items of a written stream, read lazily in order.
    ///
    /// A layout takes only this type, so what a note block can sound is decided
    /// once and the same way everywhere.
    pub struct Playable<'a, I> {
        notes: I,
        layers: &'a [Layer],
    }

    impl<'a, I> Playable<'a, I> {
        /// Wraps a written note stream, judging each item against `layers`.
        pub fn new<N: IntoIterator<IntoIter = I>>(notes: N, layers: &'a [Layer]) -> Self {
            Self {
                notes: notes.into_iter(),
                layers,
            }
        }
    }

    impl<A, T, I> Iterator for Playable<'_, I>
    where
        I: Iterator<Item = (A, T)>,
        (A, T): Sound,
    {
        type Item = (A, T);

        fn next(&mut self) -> Option<Self::Item> {
            self.notes.find_map(|item| item.with_layer(self.layers))
        }
    }

    /// One item of a playable stream, as a note block will sound it.
    ///
    /// Folding is per shape: a position names the layer that lends the note its
    /// gain, a bare tick has no layer to fold, and a tone carries no gain at
    /// all. Whatever the shape, an item that would stay silent is `None`.
    pub trait Sound: Sized {
        /// The same item with its layer folded in, or `None` when it cannot
        /// sound: a disabled layer, a gain of zero, a mob head or custom
        /// instrument, or a key outside f#3-f#5.
        fn with_layer(self, layers: &[Layer]) -> Option<Self>;
    }

    impl Sound for (Position, Note) {
        fn with_layer(self, layers: &[Layer]) -> Option<Self> {
            let (pos, note) = self;
            let layer = usize::try_from(pos.into_layer()).unwrap();
            let layer = layers.get(layer).unwrap_or(&NEUTRAL);
            let note = note.apply_layer(layer);
            (!layer.disabled && sounds(&note)).then_some((pos, note))
        }
    }

    impl Sound for (Tick, Note) {
        fn with_layer(self, _: &[Layer]) -> Option<Self> {
            sounds(&self.1).then_some(self)
        }
    }

    impl Sound for (Tick, Tone) {
        fn with_layer(self, _: &[Layer]) -> Option<Self> {
            plays(&self.1).then_some(self)
        }
    }

    /// The layer an undefined index acts as.
    static NEUTRAL: Layer = Layer::new();

    /// Whether a note block sounds `note`, whose gain is already folded.
    fn sounds(note: &Note) -> bool {
        note.velocity.get() > 0 && plays(&note.tone)
    }

    /// Whether a note block can play `tone` at all: a mob head or custom
    /// instrument, and a key outside f#3-f#5, do not.
    fn plays(tone: &Tone) -> bool {
        use Instrument::*;
        !matches!(tone.instrument, Imitate(_) | Custom(_)) && tone.key.minecraft_note().is_some()
    }
}
