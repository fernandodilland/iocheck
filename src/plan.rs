//! How the connection and the caller behave in each run.

/// Where the connection fails.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Fail {
    /// After this number of bytes.
    After(usize),
    Flush,
    Shutdown,
}

#[derive(Debug, Clone)]
pub(crate) struct Plan {
    /// How many bytes there are.
    pub(crate) length: usize,
    /// The most that the connection gives or takes each time.
    pub(crate) piece: usize,
    /// The most that the caller asks for or gives each time.
    pub(crate) buffer: usize,
    /// If there are pauses, and pieces of other sizes.
    pub(crate) is_rough: bool,
    pub(crate) fail: Option<Fail>,
    pub(crate) seed: u64,
}

const ALL: usize = usize::MAX;

/// With more bytes than these, they are not read one by one.
const SMALL: usize = 1_000;

/// The random ones with each size.
const SEEDS: u64 = 8;

pub(crate) fn plans(length: usize) -> Vec<Plan> {
    let sizes = if length <= SMALL {
        [ALL, 1, 7]
    } else {
        [ALL, 1_000, 5_000]
    };
    let mut plans = Vec::new();
    let mut add = |piece, buffer, is_rough, fail, seed| {
        plans.push(Plan {
            length,
            piece,
            buffer,
            is_rough,
            fail,
            seed,
        });
    };
    for is_rough in [false, true] {
        for piece in sizes {
            for buffer in sizes {
                for seed in 0..if is_rough { SEEDS } else { 1 } {
                    add(piece, buffer, is_rough, None, seed);
                }
            }
        }
        let after = [0, 1, length / 2, length.saturating_sub(1), length];
        let fails = after
            .into_iter()
            .filter(|&at| at <= length)
            .map(Fail::After);
        for fail in fails.chain([Fail::Flush, Fail::Shutdown]) {
            for size in sizes {
                add(size, size, is_rough, Some(fail), 0);
            }
        }
    }
    plans
}

/// How many bytes, for the messages.
pub(crate) fn bytes(count: usize) -> String {
    format!("{count} byte{}", if count == 1 { "" } else { "s" })
}

impl Plan {
    /// All at once.
    pub(crate) fn smooth(length: usize) -> Self {
        Self {
            length,
            piece: ALL,
            buffer: ALL,
            is_rough: false,
            fail: None,
            seed: 0,
        }
    }

    /// For the messages: the verbs are the ones of the connection and the caller.
    pub(crate) fn describe(&self, connection: &str, caller: &str) -> String {
        let mut text = format!("with an input of {}", bytes(self.length));
        for (verb, most) in [(connection, self.piece), (caller, self.buffer)] {
            if most < self.length {
                text = format!("{text}, {verb} up to {} each time", bytes(most));
            }
        }
        if self.is_rough {
            text += ", with pauses";
        }
        text
    }
}

/// `SplitMix64`: G. L. Steele, D. Lea and C. H. Flood, "Fast Splittable Pseudorandom Number
/// Generators", OOPSLA 2014, <https://doi.org/10.1145/2660193.2660195>.
#[derive(Debug, Clone)]
pub(crate) struct Random(pub(crate) u64);

impl Random {
    /// The limit is not zero.
    pub(crate) fn below(&mut self, limit: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        mixed ^= mixed >> 31;
        usize::try_from(mixed % limit as u64).unwrap_or(0)
    }

    pub(crate) fn one_in(&mut self, limit: usize) -> bool {
        self.below(limit) == 0
    }
}
