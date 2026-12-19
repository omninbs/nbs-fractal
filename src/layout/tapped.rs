//! Tapped delay line layout for NBS song projection.

use super::base::{signed, size_of};
use super::blocks::{Facing, ToneBlocks, WireConn, chain_block, observer};
use super::blocks::{redstone_torch, repeater, wire_state};
use super::compact::{Row, SpreadCompactLayout};
use super::compose::{EvenlyArrangedCombinator, ReverseCombinator, WithFloorCombinator};
use super::conveyor::{ConveyorError, ConveyorLayout, RowLayout as ConveyorRowLayout};
use super::tap::TapTemplate;
use super::{Axis, Layout};
use crate::{BlockPos, BlockSize, BlockState, Playable, RedStoneTick, analysis::BoundedTec};
use rsnbs::note::{Instrument, Key, Tone};
use std::{collections::HashSet, convert::Infallible, num::NonZero};

// TappedLayout
//
// ++++++++++++============++++++++++++============++++++++++++============

/// A tapped delay line driving one playing line per TEC layer.
///
/// `L` selects the playing line: [`SpreadCompactLayout`] by default, or
/// [`ConveyorLayout`] for conveyor rows.
pub struct TappedLayout<L: PlayingLine = SpreadCompactLayout> {
    /// The delay line section.
    control: ReverseCombinator<EvenlyArrangedCombinator<ReverseCombinator<TapLineLayout>>>,
    /// The playing section.
    playing: EvenlyArrangedCombinator<WithFloorCombinator<L>>,
    /// Extent of the delay line section.
    control_size: BlockPos,
    /// Extent of the playing section.
    playing_size: BlockPos,
    /// Extent of the whole layout.
    size: BlockSize,
}

impl TappedLayout<SpreadCompactLayout> {
    /// Builds the composite layout; panics if a TEC scatter gap is below 4 rt.
    ///
    /// Each TEC's offsets drive the tapped delay line (control unit); its bounded
    /// kernel drives the compact playing unit. With `balanced`, the playing lines
    /// spread their rows across the longest line's span; otherwise every line
    /// keeps its own base spacing. `max_gain` caps one tap's length; a larger gap
    /// is carried by several taps in a row, so no single tap grows past the cap.
    pub fn new<I: IntoIterator<Item = BoundedTec<Tone>>>(
        tecs: I,
        wrap_length: Option<NonZero<usize>>,
        gap: u32,
        max_gain: Option<u32>,
        full_floor: bool,
        balanced: bool,
    ) -> Self {
        Self::try_new(tecs, wrap_length, gap, max_gain, full_floor, balanced)
            .unwrap_or_else(|err| match err {})
    }
}

impl<L: PlayingLine> TappedLayout<L> {
    /// Builds the composite layout, returning a playing-line folding error.
    pub fn try_new<I: IntoIterator<Item = BoundedTec<Tone>>>(
        tecs: I,
        wrap_length: Option<NonZero<usize>>,
        gap: u32,
        max_gain: Option<u32>,
        full_floor: bool,
        balanced: bool,
    ) -> Result<Self, L::Error> {
        // empty TECs contribute no layer
        let mut tecs = tecs
            .into_iter()
            .filter(|tec| !tec.kernel.is_empty())
            .peekable();
        let mut layers = Vec::new();
        let mut current_layer = 0u32;

        // kernel -> one layer per TEC, its control line paired with its rows
        while let Some(tec) = tecs.next() {
            let tec = tec.into_inner();
            let scatter_gap = tec.min_gap();
            assert!(
                scatter_gap.is_none_or(|gap| gap >= 4),
                "tapped layout needs scatter gaps of at least 4 rt, got {scatter_gap:?}"
            );
            let repeater_coarse = scatter_gap.and_then(|gap| NonZero::new(gap / 2));
            let notes = tec
                .kernel
                .into_notes()
                .into_iter()
                .map(|(tick, tones)| (tick + current_layer * 2, tones))
                .flat_map(|(tick, tones)| tones.into_iter().map(move |tone| (tick, tone)));
            let rows = L::fold(notes, repeater_coarse, wrap_length)?;

            // the bottom line carries the switch
            let switch = tecs.peek().is_none();
            let tap = TapLineLayout::new(tec.scatter, switch, max_gain);
            layers.push((tap, rows));
            current_layer += 1;
        }

        // rows -> playing lines, aligned across the longest line
        let longest = layers.iter().map(|(_, rows)| rows.len()).max().unwrap_or(0);

        // signal propagates upward, so lower layers need more delay
        layers.reverse();
        let (layout_taps, layout_playing): (Vec<_>, Vec<_>) = layers
            .into_iter()
            .map(|(tap, rows)| {
                let count = rows.len();
                let max_rows = if balanced { longest } else { count };
                let playing = L::assemble(rows, wrap_length, max_rows, gap);
                let playing = WithFloorCombinator::new(playing, full_floor);
                (tap, playing)
            })
            .unzip();

        // arrange both sides
        let east = Axis::Easting.unit();
        let taps = layout_taps.into_iter();
        let taps = taps.map(|tap| ReverseCombinator::new(tap, east));
        // every tap line is 4 blocks tall
        let pitch = BlockPos::new(0, TapLineLayout::HEIGHT as i32, 0);
        let taps = EvenlyArrangedCombinator::new(taps, pitch);
        let control = ReverseCombinator::new(taps, east);
        // every playing line is 4 tall: three row layers plus its floor
        let playing = EvenlyArrangedCombinator::new(layout_playing, BlockPos::new(0, 4, 0));

        // composite bounding box
        let control_size = signed(control.size());
        let playing_size = signed(playing.size());
        let size = BlockPos::new(
            control_size.x + playing_size.x,
            control_size.y.max(playing_size.y),
            control_size.z.max(playing_size.z),
        );

        Ok(Self {
            control,
            playing,
            control_size,
            playing_size,
            size: size_of(size),
        })
    }
}

impl<L: PlayingLine> Layout for TappedLayout<L> {
    fn block_at(&self, pos: BlockPos) -> Option<BlockState> {
        let control = self.control_size;
        let side = pos.x < control.x;

        let (local, size) = match side {
            true => (pos, control),
            false => (pos - BlockPos::new(control.x, 0, 0), self.playing_size),
        };
        let dispatch = || match side {
            true => self.control.block_at(local),
            false => self.playing.block_at(local),
        };
        (local.x < size.x && local.y < size.y && local.z < size.z).then(dispatch)?
    }

    fn size(&self) -> BlockSize {
        self.size
    }

    /// The control lines and the playing units together.
    fn block_palette(&self, out: &mut HashSet<BlockState>) {
        self.control.block_palette(out);
        self.playing.block_palette(out);
    }
}

// TapLineLayout
//
// ++++++++++++============++++++++++++============++++++++++++============

/// A single TEC's tapped delay line.
pub struct TapLineLayout {
    delays: ReverseCombinator<EvenlyArrangedCombinator<ReverseCombinator<TapTemplate>>>,
    anchor: BlockPos,
    has_switch: bool,
    size: BlockSize,
}

impl TapLineLayout {
    /// Height of every tap line.
    const HEIGHT: u32 = 4;

    /// Builds a TEC's line of taps, one per gap between its offsets.
    pub fn new<I: IntoIterator<Item = NonZero<RedStoneTick>>>(
        offsets: I,
        has_switch: bool,
        max_gain: Option<u32>,
    ) -> Self {
        // offsets -> taps
        let taps = offsets.into_iter().scan(0, |prev, tick| {
            let gap = NonZero::new(tick.get() - *prev).expect("a gap is positive");
            *prev = tick.get();
            Some(TapTemplate::row(gap, max_gain))
        });
        let taps = taps.flatten();
        // taps -> layouts
        let taps = taps.map(|tap| ReverseCombinator::new(tap, Axis::Easting.unit()));
        let delays = EvenlyArrangedCombinator::new(taps, BlockPos::new(0, 0, 2));
        let delays = ReverseCombinator::new(delays, Axis::Easting.unit());
        // layout
        let inner = delays.size();
        let width = inner.x.max(if has_switch { 5 } else { 2 });
        let size = BlockSize::new(width, Self::HEIGHT, inner.z + 1);
        let anchor = BlockPos::new(i32::try_from(width - inner.x).unwrap(), 0, 1);

        Self {
            anchor,
            has_switch,
            size,
            delays,
        }
    }

    fn port(&self, pos: BlockPos) -> Option<BlockState> {
        use WireConn::*;
        let local_easting = signed(self.size).x - pos.x - 1;
        let local_elevation = pos.y;
        let port_wire = || {
            let switch_south = if self.has_switch { Idle } else { Side };
            let switch_west = if self.has_switch { Side } else { Idle };
            wire_state(switch_west, Side, Idle, switch_south, "0")
        };

        match (local_easting, local_elevation) {
            (1, 3) => Some(redstone_torch(Option::None::<&'static str>, true)),
            (0, 1) | (1, 2) => Some(chain_block()),
            (0, 2) => Some(port_wire()),
            (1..=4, 1) if self.has_switch => Some(chain_block()),
            (2, 2) if self.has_switch => Some(repeater("4", Facing::East, false, false)),
            (3, 2) if self.has_switch => Some(observer("west")),
            (4, 2) if self.has_switch => Some(Self::switch_button()),
            (1, 0) if !self.has_switch => Some(chain_block()),
            (1, 1) if !self.has_switch => Some(redstone_torch(Option::None::<&'static str>, false)),
            _ => Option::None,
        }
    }

    /// The switch's source button: a bass-drum note block.
    fn switch_button() -> BlockState {
        let tone = Tone::new(Instrument::BassDrum, Key::from_minecraft_note(0).unwrap());
        tone.note_block_state().unwrap_or_else(chain_block)
    }
}

impl Layout for TapLineLayout {
    fn block_at(&self, pos: BlockPos) -> Option<BlockState> {
        match pos.z == 0 {
            true => self.port(pos),
            false => self.delays.get_block(pos - self.anchor),
        }
    }

    fn size(&self) -> BlockSize {
        self.size
    }

    /// The port's fixed hardware, plus every delay element's palette.
    fn block_palette(&self, out: &mut HashSet<BlockState>) {
        use WireConn::*;
        let (switch_west, switch_south) = match self.has_switch {
            true => (Side, Idle),
            false => (Idle, Side),
        };
        out.extend([
            chain_block(),
            redstone_torch(Option::None::<&'static str>, true),
            redstone_torch(Option::None::<&'static str>, false),
            wire_state(switch_west, Side, Idle, switch_south, "0"),
            repeater("4", Facing::East, false, false),
            observer("west"),
            Self::switch_button(),
        ]);
        self.delays.block_palette(out);
    }
}

// PlayingLine
//
// TODO: Temporary AI implementation; Error is poor design for callers that
//       cannot construct valid arguments. -kemiamu
//
// ++++++++++++============++++++++++++============++++++++++++============

/// A playing-line layout that folds a layer's notes into rows and spreads
/// those rows under a tapped layout.
pub trait PlayingLine: Layout {
    /// One folded row before the line is spread.
    type Row;
    /// Error returned when a note stream cannot be folded into rows.
    type Error;

    /// Folds a layer's kernel notes into rows.
    fn fold<I, T>(
        notes: I,
        coarse: Option<NonZero<RedStoneTick>>,
        wrap_length: Option<NonZero<usize>>,
    ) -> Result<Vec<Self::Row>, Self::Error>
    where
        I: IntoIterator<Item = (RedStoneTick, T)>,
        T: Into<Tone>;

    /// Lays folded `rows` over `max_rows` slots `gap` blocks apart, where
    /// `max_rows` is at least `rows.len()`.
    fn assemble(
        rows: Vec<Self::Row>,
        wrap_length: Option<NonZero<usize>>,
        max_rows: usize,
        gap: u32,
    ) -> Self;
}

impl PlayingLine for SpreadCompactLayout {
    type Row = Row;
    type Error = Infallible;

    fn fold<I, T>(
        notes: I,
        coarse: Option<NonZero<RedStoneTick>>,
        wrap_length: Option<NonZero<usize>>,
    ) -> Result<Vec<Self::Row>, Self::Error>
    where
        I: IntoIterator<Item = (RedStoneTick, T)>,
        T: Into<Tone>,
    {
        let notes = notes.into_iter().map(|(tick, tone)| (tick, tone.into()));
        let notes = Playable::new(notes, &[]);
        Ok(Row::new(notes, coarse, wrap_length).collect())
    }

    fn assemble(
        rows: Vec<Self::Row>,
        _wrap_length: Option<NonZero<usize>>,
        max_rows: usize,
        gap: u32,
    ) -> Self {
        Self::from_rows(rows, max_rows, gap)
    }
}

impl PlayingLine for ConveyorLayout {
    type Row = ConveyorRowLayout;
    type Error = ConveyorError;

    fn fold<I, T>(
        notes: I,
        coarse: Option<NonZero<RedStoneTick>>,
        wrap_length: Option<NonZero<usize>>,
    ) -> Result<Vec<Self::Row>, Self::Error>
    where
        I: IntoIterator<Item = (RedStoneTick, T)>,
        T: Into<Tone>,
    {
        ConveyorRowLayout::fold(notes, coarse, wrap_length)
    }

    fn assemble(
        rows: Vec<Self::Row>,
        wrap_length: Option<NonZero<usize>>,
        max_rows: usize,
        gap: u32,
    ) -> Self {
        Self::from_rows(rows, wrap_length, max_rows, gap)
    }
}
