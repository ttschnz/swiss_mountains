//! Compression of heights for the viewer.
//!
//! Terrain is smooth, so a height can be predicted from its neighbours, and only the
//! difference has to be stored. Small differences need fewer bits than large ones
//! ([Golomb-Rice coding](https://en.wikipedia.org/wiki/Golomb_coding)). This gets about
//! as small as a lossless WebP, but does not depend on image decoders and on reading
//! pixels from a canvas, which some browsers falsify to prevent fingerprinting.
//!
//! The format:
//! - Heights are integers from 1 to 65535. 0 means that there is no data.
//! - Only the heights in the circle are stored ([Area::is_inside]), row by row.
//! - The prediction is `left + above - above left`. See [predict] for exceptions.
//! - Differences are mapped to 0, 1, 2, 3, 4... for 0, -1, 1, -2, 2...
//! - A value is split into the lowest `k` bits and the rest. The rest is written as that
//!   many ones followed by a zero, followed by the lowest `k` bits. If there would be
//!   [ESCAPE] ones or more, there are exactly that many ones and no zero, followed by all
//!   18 bits of the value.
//! - `k` depends on the average of the previous values, see [Average].
//! - Bits are written from the highest to the lowest of each byte.
//!
//! `decodeHeights` in `viewer.js` is the counterpart of this.

use crate::terrain::Area;

const ESCAPE: u32 = 20;
const ESCAPED_BITS: u32 = 18;

/// Compresses the heights in the circle within a square grid.
pub fn encode(heights: &[u16], size: usize) -> Vec<u8> {
    assert_eq!(heights.len(), size * size);
    let mut bits = BitWriter::default();
    let mut average = Average::default();
    for_each_prediction(size, |index, prediction, known| {
        let value = i32::from(heights[index]);
        let difference = value - prediction;
        let mapped = ((difference << 1) ^ (difference >> 31)) as u32;
        let k = average.bits();
        if mapped >> k < ESCAPE {
            bits.write((1 << (mapped >> k)) - 1, mapped >> k);
            bits.write(0, 1);
            bits.write(mapped & ((1 << k) - 1), k);
        } else {
            bits.write((1 << ESCAPE) - 1, ESCAPE);
            bits.write(mapped, ESCAPED_BITS);
        }
        average.update(mapped);
        known[index] = value;
    });
    bits.finish()
}

/// Calls the function with the index and the prediction for each height in the circle,
/// and the list where the actual height has to be put.
fn for_each_prediction(size: usize, mut next: impl FnMut(usize, i32, &mut [i32])) {
    const OUTSIDE: i32 = -1;
    let mut known = vec![OUTSIDE; size * size];
    let mut start_of_row = 0;
    for row in 0..size {
        let mut is_first = true;
        for column in 0..size {
            if !Area::is_inside(row, column, size) {
                continue;
            }
            let index = row * size + column;
            let left = if column > 0 {
                known[index - 1]
            } else {
                OUTSIDE
            };
            let above = if row > 0 {
                known[index - size]
            } else {
                OUTSIDE
            };
            let above_left = if row > 0 && column > 0 {
                known[index - size - 1]
            } else {
                OUTSIDE
            };
            let prediction = predict(left, above, above_left).unwrap_or(start_of_row);
            next(index, prediction, &mut known);
            if is_first {
                start_of_row = known[index];
                is_first = false;
            }
        }
    }
}

/// Neighbours outside of the circle are negative. If all of them are, the height is
/// predicted to be the same as at the start of the previous row.
fn predict(left: i32, above: i32, above_left: i32) -> Option<i32> {
    if left > 0 && above > 0 && above_left > 0 {
        Some(left + above - above_left)
    } else if left >= 0 && above >= 0 && above_left >= 0 {
        // At the edge of an area without data. Continue the edge.
        let is_vertical = (left > 0) == (above_left > 0);
        Some(if is_vertical { above } else { left })
    } else if left >= 0 {
        Some(left)
    } else if above >= 0 {
        Some(above)
    } else {
        None
    }
}

/// Estimates how many bits are best for the next value.
struct Average {
    sum: u32,
    count: u32,
}

impl Default for Average {
    fn default() -> Self {
        Self { sum: 16, count: 4 }
    }
}

impl Average {
    fn bits(&self) -> u32 {
        let mut bits = 0;
        while (2 * self.count) << bits < self.sum {
            bits += 1;
        }
        bits
    }

    fn update(&mut self, value: u32) {
        self.sum += value;
        self.count += 1;
        // forget old values over time
        if self.count == 64 {
            self.sum >>= 1;
            self.count >>= 1;
        }
    }
}

#[derive(Default)]
struct BitWriter {
    bytes: Vec<u8>,
    buffer: u64,
    /// Number of bits in the buffer, always less than 8 after writing.
    count: u32,
}

impl BitWriter {
    fn write(&mut self, value: u32, count: u32) {
        self.buffer = self.buffer << count | u64::from(value);
        self.count += count;
        while self.count >= 8 {
            self.count -= 8;
            self.bytes.push((self.buffer >> self.count) as u8);
        }
    }

    fn finish(mut self) -> Vec<u8> {
        if self.count > 0 {
            self.write(0, 8 - self.count);
        }
        self.bytes
    }
}

#[cfg(test)]
pub mod test {
    use super::*;

    /// Does the same as `decodeHeights` in the viewer.
    pub fn decode(bytes: &[u8], size: usize) -> Vec<u16> {
        let mut position = 0;
        let mut read = |count: u32| {
            let mut value = 0;
            for _ in 0..count {
                let bit = bytes[position / 8] >> (7 - position % 8) & 1;
                value = value << 1 | u32::from(bit);
                position += 1;
            }
            value
        };
        let mut average = Average::default();
        let mut heights = vec![0; size * size];
        for_each_prediction(size, |index, prediction, known| {
            let k = average.bits();
            let mut ones = 0;
            while ones < ESCAPE && read(1) == 1 {
                ones += 1;
            }
            let mapped = if ones < ESCAPE {
                ones << k | read(k)
            } else {
                read(ESCAPED_BITS)
            };
            average.update(mapped);
            let difference = (mapped >> 1) as i32 ^ -((mapped & 1) as i32);
            known[index] = prediction + difference;
            heights[index] = known[index] as u16;
        });
        heights
    }

    fn assert_round_trip(size: usize, height: impl Fn(usize, usize) -> u16) -> usize {
        let heights: Vec<u16> = (0..size * size)
            .map(|index| (index / size, index % size))
            .map(|(row, column)| {
                if Area::is_inside(row, column, size) {
                    height(row, column)
                } else {
                    0
                }
            })
            .collect();
        let bytes = encode(&heights, size);
        assert_eq!(decode(&bytes, size), heights);
        bytes.len()
    }

    #[test]
    fn smooth_terrain_is_small() {
        let bytes = assert_round_trip(100, |row, column| {
            let distance = (row as f32 - 45.0).hypot(column as f32 - 55.0);
            (2000.0 - 10.0 * distance + 5.0 * (column as f32 / 3.0).sin()) as u16
        });
        assert!(bytes < 100 * 100 / 2, "{bytes}");
    }

    #[test]
    fn extreme_values() {
        assert_round_trip(50, |row, column| (row * 7919 + column * 104_729) as u16);
        assert_round_trip(50, |row, column| [1, 65535][(row + column) % 2]);
        assert_round_trip(20, |_, _| 65535);
    }

    #[test]
    fn missing_data_is_small() {
        assert!(assert_round_trip(100, |_, _| 0) < 100 * 100 / 8);
        let bytes = assert_round_trip(100, |row, _| if row < 50 { 3000 } else { 0 });
        assert!(bytes < 100 * 100 / 8 + 500, "{bytes}");
        assert_round_trip(100, |row, column| {
            if (row / 7 + column / 5) % 2 == 0 {
                (1000 + row * 3 + column) as u16
            } else {
                0
            }
        });
    }

    #[test]
    fn tiny_grids() {
        for size in 1..6 {
            assert_round_trip(size, |row, column| (100 + row * 10 + column) as u16);
        }
    }
}
