//! Conveyor note block layouts for NBS song projection.
//!
//! A conveyor line folds long waits into 3-wide target-block serpentine loops
//! (up to 12 rt per block) whose even length separates adjacent rows by parity.

use super::blocks::wire_state;
use super::blocks::{Facing, WireConn, chain_block, inst_block, note_block, repeater, target};
use super::compose::{EvenlyArrangedCombinator, WithFloorCombinator};
use super::{Events, Layout};
use crate::{BlockPos, BlockSize, BlockState, RedStoneTick, forward_layout, playable::Sound};
use rsnbs::note::Tone;
use std::{collections::HashSet, error::Error, fmt, num::NonZero};

// Shell: MultiConveyorLayout
//
// ++++++++++++============++++++++++++============++++++++++++============

/// Multi-track conveyor layout: one conveyor line per track, stacked vertically.
pub struct MultiConveyorLayout(EvenlyArrangedCombinator<WithFloorCombinator<ConveyorLayout>>);

impl MultiConveyorLayout {
    /// Creates a multi-track conveyor layout from redstone note groups, one
    /// [`ConveyorLayout`] line per group.
    ///
    /// # Panics
    ///
    /// Panics if any track exceeds the 15-block 0-tick wire limit; use
    /// [`try_new`](Self::try_new) to handle overflow as an error.
    pub fn new<Trks, Trk, T>(tracks: Trks, full_floor: bool) -> Self
    where
        Trks: IntoIterator<Item = (Trk, Option<NonZero<RedStoneTick>>)>,
        Trk: IntoIterator<Item = (RedStoneTick, T)>,
        T: Into<Tone>,
    {
        Self::try_new(tracks, full_floor).unwrap_or_else(|err| panic!("{err}"))
    }

    /// Creates a multi-track conveyor layout, returning [`ConveyorError`] with
    /// the offending track index and tick if any chord exceeds the redstone
    /// signal limit.
    pub fn try_new<Trks, Trk, T>(tracks: Trks, full_floor: bool) -> Result<Self, ConveyorError>
    where
        Trks: IntoIterator<Item = (Trk, Option<NonZero<RedStoneTick>>)>,
        Trk: IntoIterator<Item = (RedStoneTick, T)>,
        T: Into<Tone>,
    {
        let layers = tracks
            .into_iter()
            .enumerate()
            .map(|(track, (notes, coarse))| {
                let line =
                    ConveyorLayout::try_new(notes, coarse).map_err(|err| err.with_track(track))?;
                Ok(WithFloorCombinator::new(line, full_floor))
            })
            .collect::<Result<Vec<_>, ConveyorError>>()?;
        let layout = EvenlyArrangedCombinator::new(layers, BlockPos::new(0, 4, 0));
        Ok(Self(layout))
    }
}

forward_layout!(MultiConveyorLayout);

// Layout: ConveyorLayout & RowLayout
//
// ++++++++++++============++++++++++++============++++++++++++============

/// One track's single-row conveyor line.
pub struct ConveyorLayout(RowLayout);

impl ConveyorLayout {
    /// Builds one track's single-row conveyor line from its note stream.
    ///
    /// # Panics
    ///
    /// Panics if a chord exceeds the 15-block 0-tick wire limit; use
    /// [`try_new`](Self::try_new) to handle overflow as an error.
    pub fn new<I: IntoIterator<Item = (RedStoneTick, T)>, T: Into<Tone>>(
        notes: I,
        repeater_coarse: Option<NonZero<RedStoneTick>>,
    ) -> Self {
        Self::try_new(notes, repeater_coarse).unwrap_or_else(|err| panic!("{err}"))
    }

    /// Builds one track's single-row conveyor line, returning [`ConveyorError`]
    /// if a chord exceeds the 15-block 0-tick redstone signal limit.
    pub fn try_new<I: IntoIterator<Item = (RedStoneTick, T)>, T: Into<Tone>>(
        notes: I,
        repeater_coarse: Option<NonZero<RedStoneTick>>,
    ) -> Result<Self, ConveyorError> {
        let notes = notes.into_iter().filter_map(|(tick, note)| {
            let tone: Tone = note.into();
            (tick, tone).with_layer(&[])
        });
        let mut events = Events::new(notes.peekable(), RedStoneTick::MAX);
        let mut state = State::default();
        let row = RowLayout::try_from_events(&mut events, &mut state, repeater_coarse, None, true)?;
        Ok(Self(row))
    }
}

forward_layout!(ConveyorLayout);

/// One directional conveyor row made of 1-block column slices.
///
/// Carries the cross-row [`State`] contract so multi-row wrapping can draw
/// bounded rows sequentially without breaking a loop or losing parity.
pub struct RowLayout {
    /// The slices of this row in travel order.
    slices: EvenlyArrangedCombinator<SliceTemplate>,
    /// Whether this row travels south (`+z`) or north (`-z`).
    south_bound: bool,
}

impl RowLayout {
    /// Draws up to `max_cols` slices from `events`, updating `state` in place
    /// for the next row.
    ///
    /// # Panics
    ///
    /// Panics if a chord exceeds the 15-block 0-tick wire limit; use
    /// [`try_from_events`](Self::try_from_events) to handle overflow as an error.
    pub fn from_events<I: Iterator<Item = (RedStoneTick, T)>, T: Into<Tone>>(
        events: &mut Events<I>,
        state: &mut State,
        repeater_coarse: Option<NonZero<RedStoneTick>>,
        max_cols: Option<NonZero<usize>>,
        south_bound: bool,
    ) -> Self {
        Self::try_from_events(events, state, repeater_coarse, max_cols, south_bound)
            .unwrap_or_else(|err| panic!("{err}"))
    }

    /// Draws up to `max_cols` slices from `events`, updating `state` in place
    /// and returning [`ConveyorError`] if a chord exceeds the 15-block wire limit.
    pub fn try_from_events<I: Iterator<Item = (RedStoneTick, T)>, T: Into<Tone>>(
        events: &mut Events<I>,
        state: &mut State,
        repeater_coarse: Option<NonZero<RedStoneTick>>,
        max_cols: Option<NonZero<usize>>,
        south_bound: bool,
    ) -> Result<Self, ConveyorError> {
        let mut builder = Builder {
            slices: Vec::new(),
            events,
            state,
            coarse: repeater_coarse.map_or(4, |c| c.get().min(4)),
            strict: repeater_coarse.is_some_and(|c| c.get() <= 4),
            south_bound,
        };
        builder.build(max_cols.map_or(usize::MAX, NonZero::get))?;
        let pitch = BlockPos::new(0, 0, if south_bound { 1 } else { -1 });
        Ok(Self {
            slices: EvenlyArrangedCombinator::new(builder.slices, pitch),
            south_bound,
        })
    }

    /// The slices stored in this row, in travel order.
    pub fn slices(&self) -> &[SliceTemplate] {
        self.slices.as_ref()
    }

    /// Number of 1-block column slices in this row.
    pub fn len(&self) -> usize {
        self.slices.as_ref().len()
    }

    /// Whether this row contains no slices.
    pub fn is_empty(&self) -> bool {
        self.slices.as_ref().is_empty()
    }

    /// Whether this row travels south (`+z`).
    pub fn south_bound(&self) -> bool {
        self.south_bound
    }
}

forward_layout!(RowLayout, slices);

// State machine: ConveyorError, State, Signal & Builder
//
// ++++++++++++============++++++++++++============++++++++++++============

/// Error returned when a note stream exceeds the conveyor layout's physical
/// redstone limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConveyorError {
    /// A single redstone tick holds more simultaneous notes than one 15-block
    /// `y = 2` redstone wire can reach.
    ChordOverflow {
        /// Zero-based index of the overflowing track (`0` for a single track).
        track: usize,
        /// Redstone tick of the overflowing chord.
        tick: RedStoneTick,
        /// Total simultaneous notes at `tick`.
        notes: usize,
        /// Maximum simultaneous notes reachable from the preceding signal state.
        limit: usize,
    },
}

impl ConveyorError {
    /// Attaches the zero-based `track` index to this error.
    fn with_track(self, track: usize) -> Self {
        match self {
            Self::ChordOverflow {
                tick, notes, limit, ..
            } => Self::ChordOverflow {
                track,
                tick,
                notes,
                limit,
            },
        }
    }
}

impl fmt::Display for ConveyorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::ChordOverflow {
                track,
                tick,
                notes,
                limit,
            } => write!(
                f,
                "track {}, redstone tick {tick}: chord has {notes} simultaneous notes, exceeding the {limit}-note redstone signal limit (split across tracks with blank layers and -b)",
                track + 1
            ),
        }
    }
}

impl Error for ConveyorError {}

/// Electrical output state left by the previous slice for the next slice or
/// multi-row turn.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Signal {
    /// Start of track: no preceding block yet; must begin with an inline repeater.
    #[default]
    Idle,
    /// Preceding slice is an inline repeater at `y = 1` (strong power, diode priority).
    Repeater,
    /// Preceding slice is a repeater-powered solid/note block at `y = 1` (strong power, non-diode).
    StrongBlock,
    /// Preceding slice carries a `y = 2` wire with remaining signal strength `1..=15`.
    Wire(u8),
}

/// Cross-slice and cross-row state carried while building conveyor rows.
///
/// For multi-row folding, set `z_odd` before each row to the world `z` parity
/// of that row's first slice (`(start_z & 1) != 0`), and inspect `signal` at
/// row exit to wire the turn cleanly without losing strength or diode priority.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct State {
    /// Parity of the next slice's world `z` coordinate (`true` = odd `z`, entry on `x = 2`).
    pub z_odd: bool,
    /// Electrical state arriving at the next slice or turn.
    pub signal: Signal,
    /// Notes already placed for the current tick's chord across rows.
    pub chord_placed: usize,
}

/// Stateful emitter driving one bounded or unbounded conveyor row.
struct Builder<'a, I: Iterator> {
    slices: Vec<SliceTemplate>,
    events: &'a mut Events<I>,
    state: &'a mut State,
    coarse: RedStoneTick,
    strict: bool,
    south_bound: bool,
}

impl<I: Iterator<Item = (RedStoneTick, T)>, T: Into<Tone>> Builder<'_, I> {
    /// Consumes events into slices until `events` drains or `limit` is reached.
    fn build(&mut self, limit: usize) -> Result<(), ConveyorError> {
        while self.slices.len() < limit {
            let Some((wait, count)) = self.events.pending() else {
                break;
            };
            let rem_cols = limit - self.slices.len();
            match wait {
                0 => self.step_notes(count, rem_cols)?,
                wait => self.step_wait(wait, rem_cols),
            }
        }
        if self.events.pending().is_some()
            && let Some(SliceTemplate::Exit { next_wire, .. }) = self.slices.last_mut()
        {
            *next_wire = true;
        }
        Ok(())
    }

    /// Pushes one slice, patching a preceding `Exit`'s forward wire if needed.
    fn push(&mut self, slice: SliceTemplate) {
        let connects_wire = matches!(
            slice,
            SliceTemplate::WireNotes { .. }
                | SliceTemplate::Entry {
                    prev_wire: true,
                    ..
                }
        );
        if connects_wire && let Some(SliceTemplate::Exit { next_wire, .. }) = self.slices.last_mut()
        {
            *next_wire = true;
        }
        self.slices.push(slice);
        self.state.z_odd = !self.state.z_odd;
    }

    /// Emits one note-bearing slice or folds the chord tail into a loop entry.
    fn step_notes(&mut self, count: usize, rem_cols: usize) -> Result<(), ConveyorError> {
        let next_wait = self.events.next_wait();
        let direct_entry = self.state.signal == Signal::Repeater && count == 1;
        let wire_entry = matches!(self.state.signal, Signal::Wire(p) if p >= 3) && count == 1;

        if (direct_entry || wire_entry)
            && let Some(wait) = next_wait
            && let Some((len, delay)) = self.plan_loop(wait, rem_cols, false, 0)
        {
            let note = Some(self.events.take_note());
            self.emit_loop(note, !direct_entry, len, delay);
            return Ok(());
        }

        let wants_loop_next = next_wait.is_some_and(|wait| {
            let budget = rem_cols.saturating_sub(1);
            self.plan_loop(wait, budget, false, 1).is_some()
        });
        if self.state.signal == Signal::Repeater && count <= 3 && !wants_loop_next {
            let notes = self.events.take_notes::<3>(count);
            self.push(SliceTemplate::SinkNotes { notes });
            self.state.signal = Signal::StrongBlock;
            self.state.chord_placed += count;
            return Ok(());
        }

        let next_power = match self.state.signal {
            Signal::Repeater => 15,
            Signal::Wire(p) if p > 1 => p - 1,
            Signal::Wire(_) => {
                return Err(ConveyorError::ChordOverflow {
                    track: 0,
                    tick: self.events.tick(),
                    notes: self.state.chord_placed + count,
                    limit: self.state.chord_placed,
                });
            }
            Signal::Idle | Signal::StrongBlock => {
                unreachable!("wire notes require a preceding repeater or wire")
            }
        };
        let notes = self.events.take_notes::<2>(count);
        self.push(SliceTemplate::WireNotes { notes });
        self.state.signal = Signal::Wire(next_power);
        self.state.chord_placed += count.min(2);
        Ok(())
    }

    /// Emits either a conveyor loop (with an optional prefix repeater when that
    /// avoids widening the loop by 2 blocks) or one inline delay slice.
    fn step_wait(&mut self, wait: RedStoneTick, rem_cols: usize) {
        let after_rep = self.state.signal == Signal::Repeater;
        let can_enter = after_rep || matches!(self.state.signal, Signal::Wire(p) if p >= 3);

        if can_enter && let Some((len, delay)) = self.plan_loop(wait, rem_cols, after_rep, 1) {
            let prefix = if self.strict && after_rep {
                self.coarse - 1
            } else {
                self.coarse
            };
            let shorter_cap = len
                .checked_sub(2)
                .filter(|&l| l >= 4)
                .map(|l| loop_max_delay(l, self.coarse, self.strict));
            if let Some(cap) = shorter_cap
                && delay == wait
                && wait <= cap + prefix
            {
                self.emit_repeater(prefix);
                self.emit_loop(None, false, len - 2, wait - prefix);
                return;
            }
            self.emit_loop(None, !after_rep, len, delay);
            return;
        }

        if self.strict && self.coarse == 1 && after_rep {
            self.push(SliceTemplate::SinkNotes { notes: [None; 3] });
            self.state.signal = Signal::StrongBlock;
            return;
        }

        // Cap a chained repeater below `coarse` both when ending the wait and
        // on the closing column of a bounded row (where the turn is non-diode).
        let closing = rem_cols == 1;
        let max_delay = match self.strict && after_rep && (wait <= self.coarse || closing) {
            true => self.coarse - 1,
            false => self.coarse,
        };
        self.emit_repeater(wait.min(max_delay));
    }

    /// Consumes `delay` waits and appends one inline repeater slice.
    fn emit_repeater(&mut self, delay: RedStoneTick) {
        self.events.take_waits(delay);
        self.push(SliceTemplate::Repeater {
            delay,
            south_bound: self.south_bound,
        });
        self.state.signal = Signal::Repeater;
        self.state.chord_placed = 0;
    }

    /// Chooses an even loop length `L >= 4` and delay `<= wait` if a conveyor
    /// loop fits `rem_cols` and is strictly shorter than straight repeaters.
    fn plan_loop(
        &self,
        wait: RedStoneTick,
        rem_cols: usize,
        after_rep: bool,
        entry_overhead: usize,
    ) -> Option<(usize, RedStoneTick)> {
        if (self.strict && self.coarse == 1) || rem_cols < 6 {
            return None;
        }
        let max_len = ((rem_cols - 2) / 2) * 2;
        let unit = 3 * self.coarse;
        let bias = 4 * self.coarse + if self.strict { 3 } else { 0 };
        let needed = ((wait + bias).div_ceil(unit) as usize).max(4);
        let ideal_len = needed + (needed % 2);
        let len = ideal_len.min(max_len);

        let min_delay = (2 * len - 2) as RedStoneTick;
        let delay = wait.min(loop_max_delay(len, self.coarse, self.strict));
        if delay < min_delay {
            return None;
        }
        let straight = straight_cost(delay, after_rep, self.coarse, self.strict);
        (len + entry_overhead < straight).then_some((len, delay))
    }

    /// Emits `Entry`, `LoopNear`, `L - 2` `LoopMid`s, `LoopFar`, and `Exit`,
    /// consuming `delay` ticks and absorbing one exit note when due.
    fn emit_loop(
        &mut self,
        entry_note: Option<Tone>,
        prev_wire: bool,
        len: usize,
        delay: RedStoneTick,
    ) {
        let entry_east = self.state.z_odd;
        let south_bound = self.south_bound;
        let (entry, center, exit) = allocate_loop(len, delay, self.coarse, self.strict);

        self.push(SliceTemplate::Entry {
            note: entry_note,
            entry_east,
            prev_wire,
            south_bound,
        });
        self.push(SliceTemplate::LoopNear {
            entry_delay: entry[0],
            entry_east,
            south_bound,
        });
        for idx in 0..(len - 2) {
            self.push(SliceTemplate::LoopMid {
                entry_lane: entry[idx + 1],
                center_delay: center[len - 3 - idx],
                exit_lane: exit[idx],
                entry_east,
                south_bound,
            });
        }
        self.push(SliceTemplate::LoopFar {
            exit_delay: exit[len - 2],
            entry_east,
            south_bound,
        });

        self.events.take_waits(delay);
        let note = match self.events.pending() {
            Some((0, _)) => Some(self.events.take_note()),
            _ => None,
        };
        self.push(SliceTemplate::Exit {
            note,
            entry_east,
            next_wire: false,
            south_bound,
        });
        self.state.signal = Signal::Wire(14);
        self.state.chord_placed = usize::from(note.is_some());
    }
}

/// Maximum delay carried by an even-length conveyor loop.
fn loop_max_delay(len: usize, coarse: RedStoneTick, strict: bool) -> RedStoneTick {
    (3 * len - 4) as RedStoneTick * coarse - if strict { 3 } else { 0 }
}

/// Number of 1-block columns needed by straight inline repeaters for `wait`.
fn straight_cost(wait: RedStoneTick, after_rep: bool, coarse: RedStoneTick, strict: bool) -> usize {
    if !strict {
        return wait.div_ceil(coarse) as usize;
    }
    if coarse == 1 {
        return (2 * wait - RedStoneTick::from(!after_rep)) as usize;
    }
    match !after_rep && wait <= coarse {
        true => 1,
        false => (wait + 1).div_ceil(coarse) as usize,
    }
}

/// Allocates `delay` across `(entry, center, exit)` lanes of an even-length
/// loop, filling mandatory repeaters first and leaving unused optional slots
/// as parity-safe redstone wire (`0`).
fn allocate_loop(
    len: usize,
    delay: RedStoneTick,
    coarse: RedStoneTick,
    strict: bool,
) -> (Vec<RedStoneTick>, Vec<RedStoneTick>, Vec<RedStoneTick>) {
    debug_assert!(len >= 4 && len.is_multiple_of(2));
    let mut entry = (0..(len - 1))
        .map(|i| RedStoneTick::from(i % 2 == 0))
        .collect::<Vec<_>>();
    let mut center = vec![1; len - 2];
    let mut exit = (0..(len - 1))
        .map(|i| RedStoneTick::from(i % 2 == 0))
        .collect::<Vec<_>>();
    let mut rem = delay - (2 * len - 2) as RedStoneTick;

    // Pass 1: fill center lane (index `len - 3` points into Near Target) and
    // mandatory outer slots (all isolated while optional slots are wire).
    let last_center = center.len() - 1;
    for (i, slot) in center.iter_mut().enumerate() {
        let cap = match strict && i == last_center {
            true => coarse - 1,
            false => coarse,
        };
        let add = rem.min(cap - *slot);
        *slot += add;
        rem -= add;
    }
    for lane in [&mut entry, &mut exit] {
        for slot in lane.iter_mut().step_by(2) {
            let add = rem.min(coarse - *slot);
            *slot += add;
            rem -= add;
        }
    }

    // Pass 2: enable parity-safe optional slots as repeaters only when needed.
    expand_outer_lane(&mut entry, &mut rem, coarse, strict);
    expand_outer_lane(&mut exit, &mut rem, coarse, strict);
    debug_assert_eq!(rem, 0);
    (entry, center, exit)
}

/// Promotes parity-safe optional wire slots in one outer lane to repeaters
/// until `rem` is spent or the lane reaches its priority-safe capacity.
fn expand_outer_lane(
    lane: &mut [RedStoneTick],
    rem: &mut RedStoneTick,
    coarse: RedStoneTick,
    strict: bool,
) {
    for j in 0..(lane.len() / 2) {
        if *rem == 0 {
            break;
        }
        if strict && j == 0 {
            *rem += 1;
        } else if strict {
            lane[2 * j] += 1;
        }
        if strict {
            lane[2 * j + 2] -= 1;
        }
        let add = (*rem).min(coarse);
        lane[2 * j + 1] = add;
        *rem -= add;
    }
}

// Template: SliceTemplate
//
// ++++++++++++============++++++++++++============++++++++++++============

/// One 1-block (`3 × 3 × 1`) column slice of a conveyor row.
#[derive(Clone, Copy)]
pub enum SliceTemplate {
    /// Center spine with `y = 2` wire and up to two side note blocks.
    WireNotes {
        /// Side notes `[x = 0, x = 2]`.
        notes: [Option<Tone>; 2],
    },
    /// Repeater-fed column with no `y = 2` wire and up to three note blocks.
    SinkNotes {
        /// Notes `[center x = 1, x = 2, x = 0]`; center falls back to `chain_block`.
        notes: [Option<Tone>; 3],
    },
    /// Straight inline repeater on the center spine.
    Repeater {
        /// Delay ticks (`1..=4`).
        delay: RedStoneTick,
        /// Travel direction of the row.
        south_bound: bool,
    },
    /// Transition into a conveyor loop, carrying up to one note opposite the
    /// entry lane (center must stay `chain_block` to insulate from `LoopNear`'s
    /// target block).
    Entry {
        /// Optional note placed opposite the entry wire.
        note: Option<Tone>,
        /// Whether the entry lane is on the east side (`x = 2`).
        entry_east: bool,
        /// Whether signal arrives from a `y = 2` wire (`true`) or inline repeater (`false`).
        prev_wire: bool,
        /// Travel direction of the row.
        south_bound: bool,
    },
    /// Near target column of a conveyor loop.
    LoopNear {
        /// Delay of the first entry-lane repeater.
        entry_delay: RedStoneTick,
        /// Whether the entry lane is on the east side (`x = 2`).
        entry_east: bool,
        /// Travel direction of the row.
        south_bound: bool,
    },
    /// Middle column of a conveyor loop (`0` on an outer lane draws straight wire).
    LoopMid {
        /// Entry-lane delay (`0` = wire, `1..=4` = repeater).
        entry_lane: RedStoneTick,
        /// Reverse center-lane repeater delay (`1..=4`).
        center_delay: RedStoneTick,
        /// Exit-lane delay (`0` = wire, `1..=4` = repeater).
        exit_lane: RedStoneTick,
        /// Whether the entry lane is on the east side (`x = 2`).
        entry_east: bool,
        /// Travel direction of the row.
        south_bound: bool,
    },
    /// Far target column of a conveyor loop.
    LoopFar {
        /// Delay of the last exit-lane repeater.
        exit_delay: RedStoneTick,
        /// Whether the entry lane is on the east side (`x = 2`).
        entry_east: bool,
        /// Travel direction of the row.
        south_bound: bool,
    },
    /// Transition out of a conveyor loop, carrying up to one note on the entry side.
    Exit {
        /// Optional note placed opposite the exit climb wire.
        note: Option<Tone>,
        /// Whether the loop entered on the east side (`x = 2`, so exit climbs on `x = 0`).
        entry_east: bool,
        /// Whether the next slice continues the `y = 2` wire forward.
        next_wire: bool,
        /// Travel direction of the row.
        south_bound: bool,
    },
}

impl SliceTemplate {
    /// Straight north-south wire (`east = none, west = none`).
    fn straight_wire() -> BlockState {
        use WireConn::{Idle, Side};
        wire_state(Idle, Idle, Side, Side, "0")
    }

    /// Maps `(entry_side, exit_side, forward, backward)` connections into world
    /// `(west, east, north, south)` redstone wire state.
    fn oriented_wire(
        entry_east: bool,
        south_bound: bool,
        entry_side: WireConn,
        exit_side: WireConn,
        forward: WireConn,
        backward: WireConn,
    ) -> BlockState {
        let (west, east) = match entry_east {
            true => (exit_side, entry_side),
            false => (entry_side, exit_side),
        };
        let (north, south) = match south_bound {
            true => (backward, forward),
            false => (forward, backward),
        };
        wire_state(west, east, north, south, "0")
    }

    /// Block for one outer lane slot of a `LoopMid` slice: straight wire at `0`
    /// or forward repeater otherwise.
    fn lane_block(delay: RedStoneTick, south_bound: bool) -> BlockState {
        let facing = match south_bound {
            true => Facing::South,
            false => Facing::North,
        };
        match delay {
            0 => Self::straight_wire(),
            d => repeater(d.to_string(), facing, false, false),
        }
    }

    /// Wire block on the entry lane (`side_x = 2, y = 1`) of an `Entry` slice.
    fn entry_wire(entry_east: bool, prev_wire: bool, south_bound: bool) -> BlockState {
        use WireConn::{Idle, Side, Up};
        match prev_wire {
            true => Self::oriented_wire(entry_east, south_bound, Idle, Up, Side, Idle),
            false => Self::straight_wire(),
        }
    }

    /// Raised `y = 2` wire on an `Exit` slice.
    fn exit_top_wire(entry_east: bool, next_wire: bool, south_bound: bool) -> BlockState {
        use WireConn::{Idle, Side};
        match next_wire {
            true => Self::oriented_wire(entry_east, south_bound, Idle, Side, Side, Idle),
            false => wire_state(Side, Side, Idle, Idle, "0"),
        }
    }
}

impl Layout for SliceTemplate {
    fn block_at(&self, pos: BlockPos) -> Option<BlockState> {
        use {Facing::*, SliceTemplate::*, WireConn::*};
        let rep = |d: RedStoneTick, south: bool| {
            repeater(
                d.to_string(),
                if south { South } else { North },
                false,
                false,
            )
        };
        let side = |entry_east: bool| if entry_east { pos.x } else { 2 - pos.x };

        match *self {
            WireNotes { notes } => match (pos.x, pos.y) {
                (0, 0) => Some(inst_block(notes[0], || BlockState::AIR)),
                (0, 1) => Some(note_block(notes[0], || BlockState::AIR)),
                (1, 0 | 1) => Some(chain_block()),
                (1, 2) => Some(Self::straight_wire()),
                (2, 0) => Some(inst_block(notes[1], || BlockState::AIR)),
                (2, 1) => Some(note_block(notes[1], || BlockState::AIR)),
                _ => None,
            },
            SinkNotes { notes } => match (pos.x, pos.y) {
                (1, 0) => Some(inst_block(notes[0], chain_block)),
                (1, 1) => Some(note_block(notes[0], chain_block)),
                (2, 0) => Some(inst_block(notes[1], || BlockState::AIR)),
                (2, 1) => Some(note_block(notes[1], || BlockState::AIR)),
                (0, 0) => Some(inst_block(notes[2], || BlockState::AIR)),
                (0, 1) => Some(note_block(notes[2], || BlockState::AIR)),
                _ => None,
            },
            Repeater { delay, south_bound } => match (pos.x, pos.y) {
                (1, 0) => Some(chain_block()),
                (1, 1) => Some(rep(delay, south_bound)),
                _ => None,
            },
            Entry {
                note,
                entry_east,
                prev_wire,
                south_bound,
            } => match (side(entry_east), pos.y) {
                (0, 0) => Some(inst_block(note, || BlockState::AIR)),
                (0, 1) => Some(note_block(note, || BlockState::AIR)),
                (1, 0 | 1) => Some(chain_block()),
                (1, 2) if prev_wire => Some(Self::oriented_wire(
                    entry_east,
                    south_bound,
                    Side,
                    Idle,
                    Idle,
                    Side,
                )),
                (2, 0) => Some(chain_block()),
                (2, 1) => Some(Self::entry_wire(entry_east, prev_wire, south_bound)),
                _ => None,
            },
            LoopNear {
                entry_delay,
                entry_east,
                south_bound,
            } => match (side(entry_east), pos.y) {
                (_, 0) => Some(chain_block()),
                (0, 1) => Some(Self::oriented_wire(
                    entry_east,
                    south_bound,
                    Side,
                    Idle,
                    Side,
                    Idle,
                )),
                (1, 1) => Some(target()),
                (2, 1) => Some(rep(entry_delay, south_bound)),
                _ => None,
            },
            LoopMid {
                entry_lane,
                center_delay,
                exit_lane,
                entry_east,
                south_bound,
            } => match (side(entry_east), pos.y) {
                (_, 0) => Some(chain_block()),
                (0, 1) => Some(Self::lane_block(exit_lane, south_bound)),
                (1, 1) => Some(rep(center_delay, !south_bound)),
                (2, 1) => Some(Self::lane_block(entry_lane, south_bound)),
                _ => None,
            },
            LoopFar {
                exit_delay,
                entry_east,
                south_bound,
            } => match (side(entry_east), pos.y) {
                (_, 0) => Some(chain_block()),
                (0, 1) => Some(rep(exit_delay, south_bound)),
                (1, 1) => Some(target()),
                (2, 1) => Some(Self::oriented_wire(
                    entry_east,
                    south_bound,
                    Idle,
                    Side,
                    Idle,
                    Side,
                )),
                _ => None,
            },
            Exit {
                note,
                entry_east,
                next_wire,
                south_bound,
            } => match (side(entry_east), pos.y) {
                (0, 0) => Some(chain_block()),
                (0, 1) => Some(Self::oriented_wire(
                    entry_east,
                    south_bound,
                    Up,
                    Idle,
                    Idle,
                    Side,
                )),
                (1, 0 | 1) => Some(chain_block()),
                (1, 2) => Some(Self::exit_top_wire(entry_east, next_wire, south_bound)),
                (2, 0) => Some(inst_block(note, || BlockState::AIR)),
                (2, 1) => Some(note_block(note, || BlockState::AIR)),
                _ => None,
            },
        }
    }

    fn size(&self) -> BlockSize {
        BlockSize::new(3, 3, 1)
    }

    /// The blocks this slice can draw: its circuitry, targets, wires, and one
    /// note and instrument block per stored tone.
    fn block_palette(&self, out: &mut HashSet<BlockState>) {
        use {Facing::*, SliceTemplate::*, WireConn::*};
        let rep = |d: RedStoneTick, south: bool| {
            repeater(
                d.to_string(),
                if south { South } else { North },
                false,
                false,
            )
        };

        out.insert(chain_block());
        match *self {
            WireNotes { .. } => {
                out.insert(Self::straight_wire());
            }
            SinkNotes { .. } => {}
            Repeater { delay, south_bound } => {
                out.insert(rep(delay, south_bound));
            }
            Entry {
                entry_east,
                prev_wire,
                south_bound,
                ..
            } => {
                out.insert(Self::entry_wire(entry_east, prev_wire, south_bound));
                if prev_wire {
                    out.insert(Self::oriented_wire(
                        entry_east,
                        south_bound,
                        Side,
                        Idle,
                        Idle,
                        Side,
                    ));
                }
            }
            LoopNear {
                entry_delay,
                entry_east,
                south_bound,
            } => {
                out.extend([
                    Self::oriented_wire(entry_east, south_bound, Side, Idle, Side, Idle),
                    target(),
                    rep(entry_delay, south_bound),
                ]);
            }
            LoopMid {
                entry_lane,
                center_delay,
                exit_lane,
                south_bound,
                ..
            } => {
                out.extend([
                    Self::lane_block(exit_lane, south_bound),
                    rep(center_delay, !south_bound),
                    Self::lane_block(entry_lane, south_bound),
                ]);
            }
            LoopFar {
                exit_delay,
                entry_east,
                south_bound,
            } => {
                out.extend([
                    rep(exit_delay, south_bound),
                    target(),
                    Self::oriented_wire(entry_east, south_bound, Idle, Side, Idle, Side),
                ]);
            }
            Exit {
                entry_east,
                next_wire,
                south_bound,
                ..
            } => {
                out.extend([
                    Self::oriented_wire(entry_east, south_bound, Up, Idle, Idle, Side),
                    Self::exit_top_wire(entry_east, next_wire, south_bound),
                ]);
            }
        }
        let tones: &[Option<Tone>] = match self {
            WireNotes { notes } => notes,
            SinkNotes { notes } => notes,
            Entry { note, .. } | Exit { note, .. } => std::slice::from_ref(note),
            Repeater { .. } | LoopNear { .. } | LoopMid { .. } | LoopFar { .. } => &[],
        };
        for tone in tones.iter().flatten() {
            out.insert(note_block(Some(tone), || BlockState::AIR));
            out.insert(inst_block(Some(tone), || BlockState::AIR));
        }
    }
}
