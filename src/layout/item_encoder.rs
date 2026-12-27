//! Item encoder projection and its channel sequence.
//!
//! NOTE: AI-generated temporary code

use super::Layout;
use crate::{BlockEntity, BlockPos, BlockSize, BlockState, Compound, Value};
use std::{collections::HashSet, fmt};

/// Channel items in order: 16 wool, then 16 carpet.
pub const CHANNEL_ITEMS: [&str; 32] = [
    "minecraft:white_wool",
    "minecraft:light_gray_wool",
    "minecraft:gray_wool",
    "minecraft:black_wool",
    "minecraft:brown_wool",
    "minecraft:red_wool",
    "minecraft:orange_wool",
    "minecraft:yellow_wool",
    "minecraft:lime_wool",
    "minecraft:green_wool",
    "minecraft:cyan_wool",
    "minecraft:light_blue_wool",
    "minecraft:blue_wool",
    "minecraft:purple_wool",
    "minecraft:magenta_wool",
    "minecraft:pink_wool",
    "minecraft:white_carpet",
    "minecraft:light_gray_carpet",
    "minecraft:gray_carpet",
    "minecraft:black_carpet",
    "minecraft:brown_carpet",
    "minecraft:red_carpet",
    "minecraft:orange_carpet",
    "minecraft:yellow_carpet",
    "minecraft:lime_carpet",
    "minecraft:green_carpet",
    "minecraft:cyan_carpet",
    "minecraft:light_blue_carpet",
    "minecraft:blue_carpet",
    "minecraft:purple_carpet",
    "minecraft:magenta_carpet",
    "minecraft:pink_carpet",
];

/// Item for empty steps and padding.
pub const EMPTY_ITEM: &str = "minecraft:barrier";

/// One item encoder step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemCode {
    /// Activates channel 0 through 31.
    Channel(u8),
    /// Leaves the step empty.
    Empty,
}

impl From<Option<u8>> for ItemCode {
    fn from(channel: Option<u8>) -> Self {
        match channel {
            Some(channel) => Self::Channel(channel),
            None => Self::Empty,
        }
    }
}

/// Errors from building an item encoder layout.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ItemEncoderError {
    /// Channel is outside 0 through 31.
    ChannelOutOfRange(u8),
    /// Sequence exceeds double chest capacity.
    TooManySteps {
        /// Requested step count.
        steps: usize,
        /// Maximum sequence length.
        capacity: usize,
    },
}

impl fmt::Display for ItemEncoderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ChannelOutOfRange(channel) => {
                write!(f, "channel {channel} is outside 0..=31")
            }
            Self::TooManySteps { steps, capacity } => {
                write!(
                    f,
                    "{steps} steps exceed the item chest capacity of {capacity}"
                )
            }
        }
    }
}

impl std::error::Error for ItemEncoderError {}

/// Placeholder for the complete encoder music machine.
pub struct MusicMachineLayout {
    /// Item encoder chest.
    item_encoder: ItemEncoderLayout,
}

impl MusicMachineLayout {
    /// Wraps an item encoder layout.
    pub fn new(item_encoder: ItemEncoderLayout) -> Self {
        Self { item_encoder }
    }

    /// Returns the item encoder chest.
    pub fn item_encoder(&self) -> &ItemEncoderLayout {
        &self.item_encoder
    }
}

impl Layout for MusicMachineLayout {
    fn block_at(&self, _pos: BlockPos) -> Option<BlockState> {
        todo!("the internal redstone music machine layout is not designed yet")
    }

    fn size(&self) -> BlockSize {
        todo!("the internal redstone music machine layout is not designed yet")
    }

    fn block_entities(&self, out: &mut Vec<BlockEntity>) {
        self.item_encoder.block_entities(out);
    }
}

/// Double chest holding the encoded item sequence.
pub struct ItemEncoderLayout {
    /// Shulker box item groups.
    boxes: Vec<[&'static str; Self::SLOTS_PER_BOX]>,
}

impl ItemEncoderLayout {
    /// Slots in each shulker box.
    pub const SLOTS_PER_BOX: usize = 27;
    /// Shulker boxes in each chest half.
    pub const BOXES_PER_HALF: usize = 27;

    /// Builds the chest and pads the last box with barriers.
    pub fn new<I>(codes: I) -> Result<Self, ItemEncoderError>
    where
        I: IntoIterator<Item = ItemCode>,
    {
        let max_steps = Self::BOXES_PER_HALF * 2 * Self::SLOTS_PER_BOX;

        let mut boxes = Vec::new();
        let mut current = [EMPTY_ITEM; Self::SLOTS_PER_BOX];
        let mut slot = 0usize;
        let mut steps = 0usize;
        for code in codes {
            if steps == max_steps {
                return Err(ItemEncoderError::TooManySteps {
                    steps: steps + 1,
                    capacity: max_steps,
                });
            }
            let item = match code {
                ItemCode::Channel(channel) => CHANNEL_ITEMS
                    .get(channel as usize)
                    .copied()
                    .ok_or(ItemEncoderError::ChannelOutOfRange(channel))?,
                ItemCode::Empty => EMPTY_ITEM,
            };
            current[slot] = item;
            slot += 1;
            steps += 1;
            if slot == Self::SLOTS_PER_BOX {
                boxes.push(current);
                current = [EMPTY_ITEM; Self::SLOTS_PER_BOX];
                slot = 0;
            }
        }
        if slot != 0 {
            boxes.push(current);
        }
        Ok(Self { boxes })
    }

    /// Returns the number of shulker boxes.
    pub fn box_count(&self) -> usize {
        self.boxes.len()
    }

    /// Builds a chest block state of the given type.
    fn chest(kind: &'static str) -> BlockState {
        BlockState {
            name: "minecraft:chest".into(),
            properties: From::from([
                ("facing".into(), "south".into()),
                ("type".into(), kind.into()),
                ("waterlogged".into(), "false".into()),
            ]),
        }
    }

    /// Encodes one shulker box item and its container.
    fn shulker_box(slot: usize, group: &[&str; Self::SLOTS_PER_BOX]) -> Value {
        let container = group.iter().enumerate().map(|(slot, item)| {
            let mut stack_item = Compound::new();
            stack_item.insert("id".into(), Value::String((*item).into()));
            let mut entry = Compound::new();
            entry.insert("slot".into(), Value::Int(slot as i32));
            entry.insert("item".into(), Value::Compound(stack_item));
            Value::Compound(entry)
        });
        let container = container.collect();
        let mut components = Compound::new();
        components.insert("minecraft:container".into(), Value::List(container));
        let mut stack = Compound::new();
        stack.insert("Slot".into(), Value::Byte(slot as i8));
        stack.insert("id".into(), Value::String("minecraft:shulker_box".into()));
        stack.insert("count".into(), Value::Int(1));
        stack.insert("components".into(), Value::Compound(components));
        Value::Compound(stack)
    }
}

impl Layout for ItemEncoderLayout {
    fn block_at(&self, pos: BlockPos) -> Option<BlockState> {
        match (pos.x, pos.y, pos.z) {
            (0, 0, 0) => Some(Self::chest("right")),
            (1, 0, 0) => Some(Self::chest("left")),
            _ => None,
        }
    }

    fn size(&self) -> BlockSize {
        BlockSize::new(2, 1, 1)
    }

    fn block_palette(&self, out: &mut HashSet<BlockState>) {
        out.insert(BlockState::AIR);
        out.insert(Self::chest("left"));
        out.insert(Self::chest("right"));
    }

    fn block_entities(&self, out: &mut Vec<BlockEntity>) {
        for half in 0..2 {
            let start = half * Self::BOXES_PER_HALF;
            let end = start + Self::BOXES_PER_HALF;
            let items = self
                .boxes
                .get(start..end)
                .unwrap_or(&[])
                .iter()
                .enumerate()
                .map(|(slot, group)| Self::shulker_box(slot, group))
                .collect();
            let mut data = Compound::new();
            data.insert("Items".into(), Value::List(items));
            data.insert("components".into(), Value::Compound(Compound::new()));
            out.push(BlockEntity {
                pos: BlockPos::new(half as i32, 0, 0),
                id: "minecraft:chest".into(),
                data,
            });
        }
    }
}
