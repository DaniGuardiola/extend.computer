//! The symbols both devices show while pairing. The order is part of the
//! protocol: it must match the desktop app's `VerificationSymbols.tsx`.
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Symbol {
    pub emoji: String,
    pub name: String,
}

/// The engine hands over eight indices below 64.
pub fn symbols(indices: &[u8; 8]) -> Vec<Symbol> {
    indices
        .iter()
        .map(|index| {
            let (emoji, name) = ALPHABET[usize::from(index & 63)];
            Symbol {
                emoji: emoji.into(),
                name: name.into(),
            }
        })
        .collect()
}

const ALPHABET: [(&str, &str); 64] = [
    ("🐶", "Dog"),
    ("🐱", "Cat"),
    ("🦁", "Lion"),
    ("🐎", "Horse"),
    ("🦄", "Unicorn"),
    ("🐷", "Pig"),
    ("🐘", "Elephant"),
    ("🐰", "Rabbit"),
    ("🐼", "Panda"),
    ("🐓", "Rooster"),
    ("🐧", "Penguin"),
    ("🐢", "Turtle"),
    ("🐟", "Fish"),
    ("🐙", "Octopus"),
    ("🦋", "Butterfly"),
    ("🌷", "Flower"),
    ("🌳", "Tree"),
    ("🌵", "Cactus"),
    ("🍄", "Mushroom"),
    ("🌍", "Globe"),
    ("🌙", "Moon"),
    ("☁️", "Cloud"),
    ("🔥", "Fire"),
    ("🍌", "Banana"),
    ("🍎", "Apple"),
    ("🍓", "Strawberry"),
    ("🌽", "Corn"),
    ("🍕", "Pizza"),
    ("🎂", "Cake"),
    ("❤️", "Heart"),
    ("😀", "Smile"),
    ("🤖", "Robot"),
    ("🎩", "Hat"),
    ("👓", "Glasses"),
    ("🔧", "Wrench"),
    ("🎅", "Santa"),
    ("👍", "Thumbs up"),
    ("☂️", "Umbrella"),
    ("⌛", "Hourglass"),
    ("⏰", "Clock"),
    ("🎁", "Gift"),
    ("💡", "Light bulb"),
    ("📕", "Book"),
    ("✏️", "Pencil"),
    ("📎", "Paperclip"),
    ("✂️", "Scissors"),
    ("🔒", "Lock"),
    ("🔑", "Key"),
    ("🔨", "Hammer"),
    ("☎️", "Telephone"),
    ("🏁", "Flag"),
    ("🚂", "Train"),
    ("🚲", "Bicycle"),
    ("✈️", "Airplane"),
    ("🚀", "Rocket"),
    ("🏆", "Trophy"),
    ("⚽", "Ball"),
    ("🎸", "Guitar"),
    ("🎺", "Trumpet"),
    ("🔔", "Bell"),
    ("⚓", "Anchor"),
    ("🎧", "Headphones"),
    ("📁", "Folder"),
    ("📌", "Pin"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alphabet_matches_the_desktop_app() {
        let source = include_str!("../../../../desktop/src/VerificationSymbols.tsx");
        let table = source
            .split_once("const alphabet = [")
            .and_then(|(_, rest)| rest.split_once("] as const;"))
            .unwrap()
            .0;
        let desktop: Vec<(&str, &str)> = table
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| {
                let quoted: Vec<_> = line.split('"').collect();
                assert_eq!(quoted.len(), 5, "{line}");
                (quoted[1], quoted[3])
            })
            .collect();
        assert_eq!(desktop, ALPHABET);
    }

    #[test]
    fn symbols_keep_their_order() {
        let shown = symbols(&[63, 0, 1, 2, 3, 4, 5, 0]);
        assert_eq!(shown[0].name, "Pin");
        assert_eq!(shown[1], shown[7]);
        assert_eq!(shown[1].emoji, "🐶");
    }
}
