//! Cascade layout for NBS song projection.

use super::Layout;
use super::blocks::{Facing, WireConn, chain_block, inst_block, note_block, repeater, wire_state};
use super::compose::{EvenlyArrangedCombinator, OverlaidCombinator};
use crate::{BlockPos, BlockSize, BlockState, Playable, forward_layout};
use rsnbs::note::{Note, Tone};
use rsnbs::types::TimeAnchor;
use std::{collections::HashSet, iter, sync::LazyLock};

// Grid
//
// The wall's fixed geometry, read by every row and by the startup.
//
// ++++++++++++============++++++++++++============++++++++++++============

/// The track centres, leftmost outward track to rightmost; a track's three slots
/// sit at its centre and the cells either side.
const TRACK: [i32; 17] = [
    0, 3, 6, 10, 15, 22, 32, 42, 45, 48, 58, 68, 75, 80, 84, 87, 90,
];

/// The track straight ahead of the listener: the middle of the wall.
const AXIS: i32 = TRACK[TRACK.len() / 2];

/// Squared ear error allowed for a centred slot or a balanced split (about 5%
/// at full volume).
const ERROR_BUDGET: i32 = 50;

// Layout: CascadeLayout
//
// A cascade reads as one continuous sweep rather than many independent lines:
// every tick gets its own row, and silent ticks keep their row so the wall stays
// evenly spaced. The whole sweep fires from one fixed startup, which absorbs the
// timing differences between tracks so each row can simply step forward.
//
// ++++++++++++============++++++++++++============++++++++++++============

/// A note stream projected as a cascade: one row per tick off a fixed startup.
pub struct CascadeLayout(OverlaidCombinator<LinkageTemplate, EvenlyArrangedCombinator<Template>>);

impl CascadeLayout {
    /// Projects a note stream, one row per redstone tick.
    pub fn new<'a, A, T, I>(notes: Playable<'a, I>) -> Self
    where
        Playable<'a, I>: Iterator<Item = (A, T)>,
        A: TimeAnchor,
        T: Into<Note>,
    {
        let mut notes = notes
            .map(|(anchor, note)| (anchor.into_tick(), note.into()))
            .peekable();
        let mut rows: Vec<Template> = Vec::new();
        while let Some(&(next, _)) = notes.peek() {
            rows.resize_with((next as usize).max(rows.len()), Template::empty);
            let row = iter::from_fn(|| notes.next_if(|&(t, _)| t == next).map(|(_, note)| note));
            rows.push(Template::new(row));
        }
        rows.resize_with(rows.len().max(1), Template::empty);

        let linkage = LinkageTemplate;
        let linkage_size = linkage.size();
        let anchor = BlockPos::new(0, 0, i32::try_from(linkage_size.z).unwrap() - 1);
        let rows = EvenlyArrangedCombinator::new(rows, BlockPos::new(0, 0, 2));
        let rows_size = rows.size();
        let size = BlockSize::new(rows_size.x, rows_size.y, linkage_size.z - 1 + rows_size.z);
        let inner = OverlaidCombinator::new(BlockPos::ORIGIN, linkage, anchor, rows, size);
        Self(inner)
    }
}

forward_layout!(CascadeLayout);

// Template
//
// One tick of the wall. Every slot is heard at a panning and volume from the
// listener, so a voice is placed by the note blocks that best reproduce what it
// should sound like, and a voice too wide for one block is split across two.
// A centred voice stays in the middle while its volume error is small; when it
// must split, the two blocks keep comparable absolute distances from the
// centre as far as the budget allows. A panned voice keeps its direction.
//
// ++++++++++++============++++++++++++============++++++++++++============

/// One tick of the wall: the voices its slots carry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Template {
    slots: [[Option<Tone>; 3]; TRACK.len()],
}

impl Template {
    /// A row with no voices.
    fn empty() -> Self {
        Self {
            slots: [[None; 3]; TRACK.len()],
        }
    }

    /// Fills a row with the voices to sound on its tick, splitting each across
    /// the one or two free note blocks whose summed ears best match its place;
    /// once the wall is full, every remaining voice stays silent.
    fn new<I: IntoIterator<Item = Note>>(notes: I) -> Self {
        let mut template = Self::empty();
        let mut free: Vec<usize> = SLOTS
            .iter()
            .enumerate()
            .filter(|(_, slot)| TRACK[slot.track] + [0, -1, 1][slot.cell] >= 0)
            .map(|(index, _)| index)
            .collect();
        for note in notes {
            let target = Ears::split(note.panning.get(), note.velocity.get());
            let Some((first, second)) = Self::best(&free, target) else {
                break;
            };
            for index in [Some(first), second].into_iter().flatten() {
                let slot = SLOTS[index];
                template.slots[slot.track][slot.cell] = Some(note.tone);
            }
            free.retain(|&index| index != first && Some(index) != second);
        }
        template
    }

    /// Picks the one or two slots whose summed ears best match `target`; `None`
    /// when full. Centred voices stay in the middle within `ERROR_BUDGET`; split
    /// pairs balance distances within it, else take the closest; panning wins.
    fn best(free: &[usize], target: Ears) -> Option<(usize, Option<usize>)> {
        let slots = &*SLOTS;
        let centered = target.left == target.right;
        let middle = TRACK.len() / 2 * 3;
        if centered && free.contains(&middle) && slots[middle].ears.error(target) <= ERROR_BUDGET {
            return Some((middle, None));
        }
        let mut choice = None;
        let mut least = i32::MAX;
        for &slot in free {
            let error = slots[slot].ears.error(target);
            if error >= least {
                continue;
            }
            least = error;
            choice = Some((slot, None));
        }
        if least == 0 {
            return choice;
        }
        let distance =
            |index: usize| (TRACK[slots[index].track] + [0, -1, 1][slots[index].cell] - AXIS).abs();
        let mut pair = None;
        for (first, second) in free
            .iter()
            .enumerate()
            .flat_map(|(at, &first)| free[at + 1..].iter().map(move |&second| (first, second)))
        {
            let error = slots[first].ears.sum(slots[second].ears).error(target);
            if error == 0 && !centered {
                return Some((first, Some(second)));
            }
            if error >= least {
                continue;
            }
            let score = if centered && error <= ERROR_BUDGET {
                (false, (distance(first) - distance(second)).abs(), error)
            } else {
                (true, 0, error)
            };
            if pair.is_none_or(|(best, _, _)| score < best) {
                pair = Some((score, first, second));
            }
        }
        pair.map_or(choice, |(_, first, second)| Some((first, Some(second))))
    }

    /// Keeps a track's middle slot powered when it carries no voice: a bare
    /// centre relays the row, while a side voice needs a solid block to be
    /// powered rather than dust.
    fn relay(&self, y: i32, track: usize) -> Option<BlockState> {
        use WireConn::*;
        let slots = &self.slots[track];
        let side = slots[1].is_some() || slots[2].is_some();
        if y == 0 || side {
            return Some(chain_block());
        }
        Some(wire_state(Idle, Idle, Side, Side, "0"))
    }
}

impl Layout for Template {
    fn block_at(&self, pos: BlockPos) -> Option<BlockState> {
        if !(0..92).contains(&pos.x) {
            return None;
        }
        let track = TRACK.iter().position(|&t| t.abs_diff(pos.x) <= 1)?;
        let cell = [0, -1, 1]
            .iter()
            .position(|&dx| TRACK[track] + dx == pos.x)?;
        match (pos.z, pos.y, cell) {
            // z = 0: the drive row, one repeater on each track's middle slot.
            (0, 0, 0) => Some(chain_block()),
            (0, 1, 0) => Some(repeater("1", Facing::South, false, false)),
            // z = 1: the note row. A bare middle slot relays rather than meeting air.
            (1, _, 0) if self.slots[track][0].is_none() => self.relay(pos.y, track),
            (1, 0, cell) => {
                self.slots[track][cell].map(|tone| inst_block(Some(tone), || BlockState::AIR))
            }
            (1, 1, cell) => {
                self.slots[track][cell].map(|tone| note_block(Some(tone), || BlockState::AIR))
            }
            _ => None,
        }
    }

    fn size(&self) -> BlockSize {
        BlockSize::new(92, 2, 2)
    }

    /// The blocks a row can draw: the drive row, the relay, and one note and
    /// instrument block per stored voice.
    fn block_palette(&self, out: &mut HashSet<BlockState>) {
        use WireConn::*;
        out.extend([
            chain_block(),
            repeater("1", Facing::South, false, false),
            wire_state(Idle, Idle, Side, Side, "0"),
        ]);
        for tone in self.slots.iter().flatten().flatten() {
            out.insert(note_block(Some(tone), || BlockState::AIR));
            out.insert(inst_block(Some(tone), || BlockState::AIR));
        }
    }
}

// Field: Slot, Ears & the wall's grid
//
// A slot is one track cell, and the image it is heard at is the same measure
// every voice is placed against. The grid fixes where those cells sit around the
// listener.
//
// ++++++++++++============++++++++++++============++++++++++++============

/// One cell of the track grid and the stereo image it is heard at.
#[derive(Clone, Copy)]
struct Slot {
    /// Index into [`TRACK`].
    track: usize,
    /// Slot within the track: centre first, then the west and east cells.
    cell: usize,
    /// The image this slot is heard at.
    ears: Ears,
}

impl Slot {
    /// Builds the slot at one track cell: panning from the horizontal angle to
    /// the listener, volume falling off linearly over a forty-eight block field.
    fn new(track: usize, cell: usize) -> Self {
        let x = TRACK[track] + [0, -1, 1][cell];
        let dx = x - AXIS;
        let panning = i8::try_from(-dx * 100 / (dx * dx + 16).isqrt()).unwrap();
        let volume = u8::try_from((48 - dx.abs()).max(0) * 100 / 48).unwrap();
        Self {
            track,
            cell,
            ears: Ears::split(panning, volume),
        }
    }
}

/// The left and right amplitudes a listener hears.
#[derive(Clone, Copy)]
struct Ears {
    /// Left amplitude heard from the listener.
    left: i32,
    /// Right amplitude heard from the listener.
    right: i32,
}

impl Ears {
    /// Splits a panning and volume into the left and right amplitudes a listener
    /// hears, rounding each ear to the nearest whole number.
    fn split(panning: i8, volume: u8) -> Self {
        let (p, v) = (i32::from(panning), i32::from(volume));
        Self {
            left: (v * (100 - p.max(0)) + 50) / 100,
            right: (v * (100 + p.min(0)) + 50) / 100,
        }
    }

    /// How far two heard images drift apart.
    fn error(self, target: Self) -> i32 {
        let (dl, dr) = (self.left - target.left, self.right - target.right);
        dl * dl + dr * dr
    }

    /// The image of both ears sounding together.
    fn sum(self, other: Self) -> Self {
        Self {
            left: self.left + other.left,
            right: self.right + other.right,
        }
    }
}

/// Every track cell as a [`Slot`], including the leftmost west cell beyond the
/// wall.
static SLOTS: LazyLock<[Slot; TRACK.len() * 3]> =
    LazyLock::new(|| std::array::from_fn(|index| Slot::new(index / 3, index % 3)));

// LinkageTemplate
//
// The fixed startup: a button drives one long chain down the centre; a
// distribution row spreads it to every track, and a riser row delays each track
// so they all reach the first row together.
//
// ++++++++++++============++++++++++++============++++++++++++============

/// The fixed z0..=z4 startup.
struct LinkageTemplate;

impl Layout for LinkageTemplate {
    fn block_at(&self, pos: BlockPos) -> Option<BlockState> {
        use WireConn::*;
        match (pos.z, pos.y, pos.x) {
            // z0..=z2
            (0..=2, 0, AXIS) => Some(chain_block()),
            (0, 1, AXIS) => Some(button()),
            (1..=2, 1, AXIS) => Some(repeater("4", Facing::South, false, false)),
            // z3
            (3, 1, 1 | 16 | 30) => Some(repeater("1", Facing::West, false, false)),
            (3, 1, 60 | 74 | 89) => Some(repeater("1", Facing::East, false, false)),
            (3, 1, 0) => Some(wire_state(Idle, Side, Idle, Side, "0")),
            (3, 1, 90) => Some(wire_state(Side, Idle, Idle, Side, "0")),
            (3, 1, AXIS) => Some(wire_state(Side, Side, Side, Side, "0")),
            (3, 1, x) if TRACK.contains(&x) => Some(wire_state(Side, Side, Idle, Side, "0")),
            (3, 0, 0..=90) => Some(chain_block()),
            (3, 1, 0..=90) => Some(wire_state(Side, Side, Idle, Idle, "0")),
            // z4
            (4, 0, x) if TRACK.contains(&x) => Some(chain_block()),
            (4, 1, 0 | 90) => Some(repeater("1", Facing::South, false, false)),
            (4, 1, 3 | 6 | 10 | 15) => Some(repeater("2", Facing::South, false, false)),
            (4, 1, 75 | 80 | 84 | 87) => Some(repeater("2", Facing::South, false, false)),
            (4, 1, 22 | 68) => Some(repeater("3", Facing::South, false, false)),
            (4, 1, 32 | 42 | AXIS | 48 | 58) => Some(repeater("4", Facing::South, false, false)),
            _ => None,
        }
    }

    fn size(&self) -> BlockSize {
        BlockSize::new(92, 2, 5)
    }

    /// The whole fixed startup: its chain, button, repeaters and wire links.
    fn block_palette(&self, out: &mut HashSet<BlockState>) {
        use Facing::{East, South, West};
        use WireConn::*;
        out.extend([
            chain_block(),
            button(),
            repeater("1", South, false, false),
            repeater("1", West, false, false),
            repeater("1", East, false, false),
            repeater("2", South, false, false),
            repeater("3", South, false, false),
            repeater("4", South, false, false),
            wire_state(Idle, Side, Idle, Side, "0"),
            wire_state(Side, Idle, Idle, Side, "0"),
            wire_state(Side, Side, Side, Side, "0"),
            wire_state(Side, Side, Idle, Side, "0"),
            wire_state(Side, Side, Idle, Idle, "0"),
        ]);
    }
}

/// The centre source button.
fn button() -> BlockState {
    let properties = From::from([
        ("face".into(), "floor".into()),
        ("facing".into(), "south".into()),
        ("powered".into(), "false".into()),
    ]);
    BlockState {
        name: "minecraft:stone_button".into(),
        properties,
    }
}
