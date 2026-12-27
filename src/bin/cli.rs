use clap::Parser;
use itertools::Either;
use nbs_fractal::Playable;
use nbs_fractal::analysis::reuse::{plan_to_tecs, reuse_flow};
use nbs_fractal::analysis::{BoundedTec, TePlane, TransEqClass};
use nbs_fractal::layout::cascade::CascadeLayout;
use nbs_fractal::layout::compact::{MultiCompactLayout, SpreadCompactLayout};
use nbs_fractal::layout::compose::WithFloorCombinator;
use nbs_fractal::layout::conveyor::{ConveyorLayout, MultiConveyorLayout};
use nbs_fractal::layout::fishbone::MultiFishboneLayout;
use nbs_fractal::layout::linear::{MultiLinearLayout, StackedLinearLayout};
use nbs_fractal::layout::tapped::{PlayingLine, TappedLayout};
use nbs_fractal::layout::torrent::TorrentLayout;
use nbs_fractal::layout::{Layout, Metadata};
use rsnbs::note::{Note, NoteStreamExt, Notes, Tone};
use rsnbs::song::{Layer, Song};
use rsnbs::types::{Position, Tick, TimeAnchor};
use std::{collections::BTreeSet, fmt, fs::File, num::NonZero, path::Path, str::FromStr};

// Cli
//
// ++++++++++++============++++++++++++============++++++++++++============

#[derive(Parser)]
#[command(
    name = "nbs-fractal",
    about = "Generate Minecraft projections from NBS songs"
)]
enum Cli {
    Compact(Compact),
    Conveyor(Conveyor),
    Linear(Linear),
    Fishbone(Fishbone),
    Cascade(Cascade),
    Torrent(Torrent),
    Decompose(Decompose),
    Match(Match),
    Tapped(Tapped),
}

fn main() {
    match Cli::parse() {
        Cli::Compact(cmd) => cmd.run(),
        Cli::Conveyor(cmd) => cmd.run(),
        Cli::Linear(cmd) => cmd.run(),
        Cli::Fishbone(cmd) => cmd.run(),
        Cli::Cascade(cmd) => cmd.run(),
        Cli::Torrent(cmd) => cmd.run(),
        Cli::Decompose(cmd) => cmd.run(),
        Cli::Match(cmd) => cmd.run(),
        Cli::Tapped(cmd) => cmd.run(),
    }
}

// Compact
//
// ++++++++++++============++++++++++++============++++++++++++============

/// Layout (Compact): Compact variable-length packed structure.
///
/// Footprint first: the event stream is packed into densely stacked cells,
/// giving a variable-length structure with no wasted gaps. It supports periodic
/// signals and accommodates Java Edition's terminal-repeater behaviour.
#[derive(clap::Args)]
struct Compact {
    /// Path to input NBS file
    input: String,
    /// Path to output litematic file
    #[arg(default_value = "out/generated_compact.litematic")]
    output: String,
    /// Max columns per row before wrapping (0 = no wrap)
    #[arg(short, long, default_value_t = 16)]
    wrap: usize,
    /// Repeater delay coarseness 1-4 (0 = unlimited)
    #[arg(short, long, default_value_t = 0)]
    coarse: u32,
    /// Block spacing between adjacent tracks (0 = interlocked)
    #[arg(short, long, default_value_t = 0)]
    gap: u32,
    /// Add a full floor platform below the build
    #[arg(short, long)]
    full_floor: bool,
    /// Split even/odd game ticks into separate tracks
    #[arg(long)]
    halves: bool,
    /// Split the song into tracks on blank layers
    #[arg(short = 'b', long)]
    breaks: bool,
}

impl Compact {
    fn run(self) {
        let song = open_song(&self.input);
        let layers = &song.layers;
        let tempo = song.header.tempo;
        let coarse = NonZero::new(self.coarse);
        let groups = match self.breaks {
            true => song.notes.split_by_layer_gaps(),
            false => vec![song.notes],
        };
        let tracks = groups
            .into_iter()
            .flat_map(|group| group_lines(group, tempo, self.halves, coarse))
            .map(|(notes, coarse)| (Playable::new(notes, layers), coarse));
        let wrap_length = NonZero::new(self.wrap);
        let layout = MultiCompactLayout::new(tracks, wrap_length, self.gap, self.full_floor);
        let description = format!("Compact from {}", self.input);
        write_schematic(layout, Floor::None, description, &self.output);
    }
}

// Conveyor
//
// ++++++++++++============++++++++++++============++++++++++++============

/// Layout (Conveyor): High-density long-delay packed structure.
///
/// Folds long waits into 3-wide target-block serpentine loops while keeping
/// short waits inline, trading short-delay density for up to 12 rt per block
/// on long waits. Optionally folds column slices into serpentine rows.
#[derive(clap::Args)]
struct Conveyor {
    /// Path to input NBS file
    input: String,
    /// Path to output litematic file
    #[arg(default_value = "out/generated_conveyor.litematic")]
    output: String,
    /// Max slices per row before wrapping (0 = no wrap)
    #[arg(short, long, default_value_t = 0)]
    wrap: usize,
    /// Repeater delay coarseness 1-4 (0 = unlimited)
    #[arg(short, long, default_value_t = 0)]
    coarse: u32,
    /// Block spacing between adjacent rows (0 = interlocked)
    #[arg(short, long, default_value_t = 0)]
    gap: u32,
    /// Add a full floor platform below the build
    #[arg(short, long)]
    full_floor: bool,
    /// Split even/odd game ticks into separate tracks
    #[arg(long)]
    halves: bool,
    /// Split the song into tracks on blank layers
    #[arg(short = 'b', long)]
    breaks: bool,
}

impl Conveyor {
    fn run(self) {
        let song = open_song(&self.input);
        let layers = &song.layers;
        let tempo = song.header.tempo;
        let coarse = NonZero::new(self.coarse);
        let groups = match self.breaks {
            true => song.notes.split_by_layer_gaps(),
            false => vec![song.notes],
        };
        let tracks = groups
            .into_iter()
            .flat_map(|group| group_lines(group, tempo, self.halves, coarse))
            .map(|(notes, coarse)| {
                let notes =
                    Playable::new(notes, layers).map(|(pos, note)| (pos.into_tick(), note.tone));
                (notes, coarse)
            });
        let layout = match MultiConveyorLayout::try_new(
            tracks,
            NonZero::new(self.wrap),
            self.gap,
            self.full_floor,
        ) {
            Ok(layout) => layout,
            Err(err) => {
                eprintln!("Error: {err}");
                std::process::exit(1);
            }
        };
        let description = format!("Conveyor from {}", self.input);
        write_schematic(layout, Floor::None, description, &self.output);
    }
}

/// Rescales one note group and breaks it into coarseness-tagged redstone lines.
///
/// With `halves` the group is rescaled to game ticks (20 t/s) and the two game
/// ticks sharing a redstone tick go to separate lines; otherwise it is rescaled
/// to redstone ticks (10 t/s) and collapses onto a single line.
fn group_lines(
    group: Notes,
    tempo: f32,
    halves: bool,
    coarse: Option<NonZero<Tick>>,
) -> impl Iterator<Item = (Vec<(Position, Note)>, Option<NonZero<Tick>>)> {
    let rate = if halves { 20 } else { 10 };
    let notes = group.rescale_to_tick_rate(tempo, rate);
    let lines = match halves {
        true => split_halves(notes).to_vec(),
        false => vec![notes.collect()],
    };
    lines
        .into_iter()
        .filter(|line| !line.is_empty())
        .map(move |line| (line, coarse))
}

/// Splits a game-tick note stream into two redstone lines by tick parity.
fn split_halves<I, A, T>(notes: I) -> [Vec<(A, T)>; 2]
where
    I: IntoIterator<Item = (A, T)>,
    A: TimeAnchor,
{
    let mut lines: [Vec<(A, T)>; 2] = Default::default();
    for (anchor, note) in notes {
        let tick = anchor.into_tick();
        lines[(tick % 2) as usize].push((anchor.with_tick(tick / 2), note));
    }
    lines
}

// Linear
//
// ++++++++++++============++++++++++++============++++++++++++============

/// Layout (Linear): Foldable timeline with side branches.
///
/// Each backbone can carry one unit of branch, played evenly along time,
/// supporting 20 t/s. The wrap option folds it.
#[derive(clap::Args)]
struct Linear {
    /// Path to input NBS file
    input: String,
    /// Path to output litematic file
    #[arg(default_value = "out/generated_linear.litematic")]
    output: String,
    /// Block spacing between adjacent tracks (0 = interlocked)
    #[arg(short, long, default_value_t = 0)]
    gap: u32,
    /// Max columns per row before wrapping (0 = no wrap)
    #[arg(short, long, default_value_t = 0)]
    wrap: usize,
    /// Floor platform mode
    #[arg(short = 'F', long, value_enum, default_value_t)]
    floor: Floor,
    /// Keep the song on one track, ignoring blank layers
    #[arg(short = 'B', long = "no-breaks")]
    no_breaks: bool,
}

impl Linear {
    fn run(self) {
        let song = open_song(&self.input);
        let notes: Notes = song.notes.rescale_to_game_tick(song.header.tempo).collect();
        let song_length = notes.tick_count();
        let tracks: Vec<Notes> = match self.no_breaks {
            true => vec![notes],
            false => notes.split_by_layer_gaps(),
        };
        let tracks = tracks
            .into_iter()
            .map(|notes| Playable::new(notes, &song.layers));
        let description = format!("Linear from {}", self.input);

        if let Some(wrap) = NonZero::new(self.wrap) {
            let full = self.floor.full();
            let layout = StackedLinearLayout::new(tracks, Some(wrap), self.gap, full, song_length);
            write_schematic(layout, Floor::None, description, &self.output);
        } else {
            let layout = MultiLinearLayout::new(tracks, self.gap, song_length);
            write_schematic(layout, self.floor, description, &self.output);
        }
    }
}

// Fishbone
//
// ++++++++++++============++++++++++++============++++++++++++============

/// Layout (Fishbone): Linear timeline with side branches.
///
/// Each backbone can carry three units of branches, played evenly along time.
#[derive(clap::Args)]
struct Fishbone {
    /// Path to input NBS file
    input: String,
    /// Path to output litematic file
    #[arg(default_value = "out/generated_fishbone.litematic")]
    output: String,
    /// Block spacing between adjacent tracks (0 = interlocked)
    #[arg(short, long, default_value_t = 0)]
    gap: u32,
    /// Floor platform mode
    #[arg(short = 'F', long, value_enum, default_value_t)]
    floor: Floor,
    /// Keep the song on one track, ignoring blank layers
    #[arg(short = 'B', long = "no-breaks")]
    no_breaks: bool,
}

impl Fishbone {
    fn run(self) {
        let song = open_song(&self.input);
        let notes: Notes = song.notes;
        let song_length = notes.tick_count();
        let tracks: Vec<Notes> = match self.no_breaks {
            true => vec![notes],
            false => notes.split_by_layer_gaps(),
        };
        let tracks = tracks
            .into_iter()
            .map(|notes| Playable::new(notes, &song.layers));
        let layout = MultiFishboneLayout::new(tracks, self.gap, song_length);
        let description = format!("Fishbone from {}", self.input);
        write_schematic(layout, self.floor, description, &self.output);
    }
}

// Cascade
//
// ++++++++++++============++++++++++++============++++++++++++============

/// Layout (Cascade): Wall of rows with pan and volume.
///
/// One row per tick laid off a fixed startup, each voice placed by where it is
/// heard. A voice too wide for one note block is split across two, which a
/// single-slot layout cannot do.
#[derive(clap::Args)]
struct Cascade {
    /// Path to input NBS file
    input: String,
    /// Path to output litematic file
    #[arg(default_value = "out/generated_cascade.litematic")]
    output: String,
    /// Floor platform mode
    #[arg(short = 'F', long, value_enum, default_value_t)]
    floor: Floor,
}

impl Cascade {
    fn run(self) {
        let song = open_song(&self.input);
        let layout = CascadeLayout::new(Playable::new(song.notes, &song.layers));
        let description = format!("Cascade from {}", self.input);
        write_schematic(layout, self.floor, description, &self.output);
    }
}

// Torrent
//
// ++++++++++++============++++++++++++============++++++++++++============

/// Layout (Torrent): Tunnel of slices with pan and volume.
///
/// A tunnel of whole slices laid tick by tick, read from one fixed viewpoint, so
/// a voice lands where it is heard. The design can reproduce volume and panning
/// across a wide field.
#[derive(clap::Args)]
struct Torrent {
    /// Path to input NBS file
    input: String,
    /// Path to output litematic file
    #[arg(default_value = "out/generated_torrent.litematic")]
    output: String,
    /// Keep only the notes before this many ticks
    #[arg(short = 't', long)]
    ticks: Option<u32>,
    /// Load every track, even ones that never sound
    #[arg(long)]
    all_tracks: bool,
    /// Track centres relative to the axis, e.g. `--track "-8,12"`; replaces the
    /// built-in set. East is negative x and up is positive y.
    #[arg(long = "track", value_name = "x,y")]
    tracks: Vec<Track>,
}

impl Torrent {
    fn run(self) {
        let song = open_song(&self.input);
        let limit = self.ticks.unwrap_or(u32::MAX);
        let notes = song
            .notes
            .into_iter()
            .filter(|(pos, _)| pos.into_tick() < limit);
        let tracks = match self.tracks.is_empty() {
            true => Either::Left(TorrentLayout::DEFAULT_TRACKS.into_iter()),
            false => Either::Right(self.tracks.iter().map(|t| (t.0, t.1))),
        };
        let layout =
            TorrentLayout::new(Playable::new(notes, &song.layers), tracks, !self.all_tracks);
        let description = format!("Torrent from {}", self.input);
        write_schematic(layout, Floor::None, description, &self.output);
    }
}

/// One track centre relative to the torrent axis, two whole numbers split by any
/// non-digit but the sign, e.g. "-8/12". East is negative x and up is positive y.
#[derive(Clone, Debug)]
struct Track(i32, i32);

impl FromStr for Track {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        use itertools::Itertools;
        let parse = |t: &str| t.parse().map_err(|_| format!("invalid number: {t}"));
        let (x, y) = s
            .split(|c: char| !c.is_ascii_digit() && c != '-')
            .filter(|t| !t.is_empty())
            .collect_tuple()
            .ok_or(format!("expected x,y: {s}"))?;
        Ok(Track(parse(x)?, parse(y)?))
    }
}

// Decompose
//
// ++++++++++++============++++++++++++============++++++++++++============

// **Experimental**: output may change.

/// Automatically decompose NBS files into TEC groups.
///
/// Decomposes translation equivalence classes automatically, and saves them in
/// NBS format.
#[derive(clap::Args)]
struct Decompose {
    /// Path to input NBS file
    input: String,
    /// Path to output NBS file
    #[arg(default_value = "out/generated_decompose.tec.nbs")]
    output: String,
    /// Max number of layers (TECs) to generate (0 = no budget)
    #[arg(short, long, default_value_t = 3)]
    layers: usize,
}

impl Decompose {
    fn run(self) {
        let song = open_song(&self.input);

        // match on the raw file ticks: the output NBS keeps the original timing.
        let points = song
            .notes
            .iter()
            .map(|(pos, note)| (pos.into_tick(), note.tone));
        let all_plane: TePlane<Tone> = points.collect();

        // Layer budget: decomposition stops once the budget runs out; 0 = no
        // budget (the residual keeps no same-tone pairing).
        let max_layers = match self.layers {
            0 => usize::MAX,
            n => n,
        };
        // Decompose keeps a conservative 8 redstone-tick floor. The tapped
        // layout can build 4 rt segments, but 8 rt is the decomposition policy;
        // the layers are rescaled before that layout reads them, so the budget
        // is spent in the rescaled domain. Layers under that gap stay residual.
        let min_step = redstone_step(&song, 8);
        let (plan, _, residual) = reuse_flow(&all_plane, 6, max_layers, min_step);
        let (tecs, skipped) = plan_to_tecs(plan, residual, min_step);
        if skipped > 0 {
            eprintln!("decompose: skipped {skipped} layer(s) below tapped granularity");
        }
        let tecs: Vec<BoundedTec<Tone>> = tecs.into_iter().map(BoundedTec::new).collect();

        write_tec_groups(
            song,
            tecs,
            &self.output,
            format!("Decompose from {}", self.input),
        );
    }
}

// Match
//
// ++++++++++++============++++++++++++============++++++++++++============

/// Manually decompose NBS files into TEC groups.
///
/// Decomposes translation equivalence classes from manually entered match
/// rules, and saves them in NBS format.
#[derive(clap::Args)]
struct Match {
    /// Path to input NBS file
    input: String,
    /// Path to output NBS file
    #[arg(default_value = "out/generated_match.tec.nbs")]
    output: String,
    /// Match rule offsets, split by any non-digit; multiple rules in order
    #[arg(short, long, num_args = 1..)]
    rules: Vec<Rule>,
}

impl Match {
    fn run(self) {
        let song = open_song(&self.input);

        // match on the raw file ticks: the output NBS keeps the original timing.
        let points = song
            .notes
            .iter()
            .map(|(pos, note)| (pos.into_tick(), note.tone));
        let mut residual: TePlane<Tone> = points.collect();

        // one TEC per rule, extracting from the shared residual in order.
        let mut tecs: Vec<BoundedTec<Tone>> = self
            .rules
            .into_iter()
            .map(|rule| extract_tec(&mut residual, rule))
            .collect();

        // keep the rest.
        if !residual.is_empty() {
            let rest = TransEqClass::new(BTreeSet::new(), residual);
            tecs.push(BoundedTec::new(rest));
        }

        // one layer group per TEC; `concat` leaves a blank layer between groups.
        write_tec_groups(
            song,
            tecs,
            &self.output,
            format!("Match from {}", self.input),
        );
    }
}

/// Extracts one TEC from `residual` under a rule's offsets.
fn extract_tec(residual: &mut TePlane<Tone>, Rule(scatter): Rule) -> BoundedTec<Tone> {
    let scatter = scatter.into_iter().filter_map(NonZero::new).collect();
    BoundedTec::extract_from(residual, scatter)
}

/// Packs a TEC's expansion onto its own layers.
fn tec_notes(tec: BoundedTec<Tone>) -> Notes<Position, Note> {
    let points = tec
        .into_inner()
        .expand()
        .into_points()
        .map(|(tick, tone)| (tick, Note::from(tone)));
    points.pack_layers().collect()
}

/// Rewrites `song` with one layer group per TEC and writes it as an NBS.
///
/// Each TEC's expansion is packed onto its own layers; `concat` leaves a
/// blank layer between groups. Original layer assignments are discarded.
fn write_tec_groups(mut song: Song, tecs: Vec<BoundedTec<Tone>>, output: &str, name: String) {
    let notes: Notes<Position, Note> = tecs.into_iter().map(tec_notes).concat().collect();
    let layers = notes.layer_count() as usize;
    song.notes = notes;
    song.layers = vec![Layer::default(); layers];
    song.header.song_name = name;
    write_song(output, song);
}

/// One match rule's offsets, split by any non-digit, e.g. "4,8".
#[derive(Clone, Debug)]
struct Rule(Vec<Tick>);

impl FromStr for Rule {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let parse = |t: &str| t.parse().map_err(|_| format!("invalid tick: {t}"));
        let tokens = s.split(|c: char| !c.is_ascii_digit());
        let offsets: Result<_, _> = tokens.filter(|t| !t.is_empty()).map(parse).collect();
        Ok(Rule(offsets?))
    }
}

// Tapped
//
// ++++++++++++============++++++++++++============++++++++++++============

/// Layout (Tapped): Tapped delay line simulating TEC.
///
/// A direct descriptive structure for the translation equivalence class design:
/// a tapped delay line controls the repetition pattern, using a compact or
/// conveyor playing unit.
#[derive(clap::Args)]
struct Tapped {
    /// Path to input NBS file
    input: String,
    /// Path to output litematic file
    #[arg(default_value = "out/generated_tapped.litematic")]
    output: String,
    /// Max columns or slices per row before wrapping (0 = no wrap)
    #[arg(short, long, default_value_t = 18)]
    wrap: usize,
    /// Block spacing between adjacent tracks (0 = interlocked)
    #[arg(short, long, default_value_t = 0)]
    gap: u32,
    /// Largest tap length gain, in chain columns past the head (omit for none)
    #[arg(long = "max-gain")]
    max_gain: Option<u32>,
    /// Add a full floor platform below the build
    #[arg(short, long)]
    full_floor: bool,
    /// Keep every playing line at its own pitch instead of aligning rows
    #[arg(long = "no-balance")]
    no_balance: bool,
    /// Playing unit row style
    #[arg(long, value_enum, default_value_t)]
    playing: PlayingUnit,
}

/// Tapped playing unit row style.
#[derive(Clone, Copy, PartialEq, Eq, Default, clap::ValueEnum)]
enum PlayingUnit {
    /// Compact packed rows.
    #[default]
    Compact,
    /// Conveyor slice rows.
    Conveyor,
}

impl Tapped {
    fn run(self) {
        let song = open_song(&self.input);

        // Split into TEC groups on the native ticks, then rescale each group as a
        // `(Tick, Event)` stream into redstone ticks before restoring. Rescaling
        // first is fine as long as multiplicities are kept: folding into a
        // position-keyed `Notes` map would overwrite the notes that collapse
        // onto one redstone tick and so erase the `K (+) S` factor.
        let restore = |group: Notes| {
            let notes = group.into_iter().map(|(p, n)| (p, n.tone));
            let notes: Notes<Position, Tone> = notes.collect();
            let ticks = notes.rescale_to_redstone_tick(song.header.tempo);
            let plane: TePlane<Tone> = ticks.map(|(p, t)| (p.into_tick(), t)).collect();
            BoundedTec::restore(&plane)
        };
        let tecs: Vec<BoundedTec<Tone>> = song
            .notes
            .split_by_layer_gaps()
            .into_iter()
            .map(restore)
            .collect();

        match self.playing {
            PlayingUnit::Compact => self.run_with::<SpreadCompactLayout>(tecs),
            PlayingUnit::Conveyor => self.run_with::<ConveyorLayout>(tecs),
        }
    }

    fn run_with<L: PlayingLine>(self, tecs: Vec<BoundedTec<Tone>>)
    where
        L::Error: fmt::Display,
    {
        let layout = self.build::<L>(tecs.clone());
        let whole = layout.size();
        println!(
            "# {}: build={}x{}x{} volume={}",
            self.input,
            whole.x,
            whole.y,
            whole.z,
            whole.volume()
        );
        for (index, tec) in tecs.iter().enumerate() {
            let alone = self.build::<L>([tec.clone()]);
            let size = alone.size();
            println!(
                "  layer{}: size={}x{}x{} volume={}",
                index + 1,
                size.x,
                size.y,
                size.z,
                size.volume()
            );
        }
        let description = format!("Tapped from {}", self.input);
        write_schematic(layout, Floor::None, description, &self.output);
    }

    fn build<L: PlayingLine>(
        &self,
        tecs: impl IntoIterator<Item = BoundedTec<Tone>>,
    ) -> TappedLayout<L>
    where
        L::Error: fmt::Display,
    {
        TappedLayout::<L>::try_new(
            tecs,
            NonZero::new(self.wrap),
            self.gap,
            self.max_gain,
            self.full_floor,
            !self.no_balance,
        )
        .unwrap_or_else(|err| {
            eprintln!("Error: {err}");
            std::process::exit(1);
        })
    }
}

// Utils
//
// ++++++++++++============++++++++++++============++++++++++++============

/// Writes the layout as a streaming litematic projection, wrapping the layout in
/// a floor platform when requested, and reports it.
fn write_schematic<L: Layout>(layout: L, floor: Floor, description: String, output: &str) {
    const NAME: &str = "Note Block Track Schematic";
    const AUTHOR: &str = "nbs-fractal";
    let metadata = Metadata {
        name: NAME,
        description: &description,
        author: AUTHOR,
        minecraft_data_version: 2975,
    };
    ensure_parent(output);
    let file = File::create(output).unwrap();
    match floor {
        Floor::None => layout.as_litematic(metadata, file),
        _ => WithFloorCombinator::new(layout, floor.full()).as_litematic(metadata, file),
    }
    .unwrap();
    eprintln!("Wrote {output}");
}

/// Floor platform mode.
#[derive(Clone, Copy, PartialEq, Eq, Default, clap::ValueEnum)]
enum Floor {
    /// No floor platform.
    #[default]
    None,
    /// Full coverage platform.
    Full,
    /// Platform only below gravity blocks.
    Gravity,
}

impl Floor {
    /// Full-coverage flag for layouts that always carry a floor.
    fn full(self) -> bool {
        matches!(self, Floor::Full)
    }
}

/// Loads the input song.
fn open_song(input: &str) -> Song {
    Song::open_nbs(input).unwrap()
}

/// The smallest raw tick step that spans at least `min` redstone ticks once
/// `song` is rescaled, so a tapped layer built on it stays realizable.
fn redstone_step(song: &Song, min: Tick) -> Tick {
    let tempo = song.header.tempo;
    let gap = |raw: Tick| {
        let mut ticks = [(0, ()), (raw, ())]
            .into_iter()
            .rescale_to_redstone_tick(tempo);
        let first = ticks.next().expect("probe has two ticks").0;
        ticks.next().expect("probe has two ticks").0 - first
    };
    (min..)
        .find(|&raw| gap(raw) >= min)
        .expect("step grows without bound")
}

/// Ensures the parent directory exists, writes the song as NBS, and reports it.
fn write_song(output: &str, mut song: Song) {
    ensure_parent(output);
    song.save_nbs(output).unwrap();
    eprintln!("Wrote {output}");
}

/// Creates the output's parent directory when it has one.
fn ensure_parent(output: &str) {
    let parent = Path::new(output)
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty());
    if let Some(dir) = parent {
        std::fs::create_dir_all(dir).unwrap();
    }
}
