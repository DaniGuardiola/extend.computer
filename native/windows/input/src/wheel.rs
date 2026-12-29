//! Wheel movement in the wire's unit, macOS pixels.

/// Wheel units in one pixel: a notch is 120 units or 10 pixels.
const PIXEL: i32 = 12;

/// One wheel's movement. Touchpads and fine wheels turn by less than a pixel at
/// a time, so what is left over counts towards the next turn.
#[derive(Default)]
pub struct Wheel {
    rest: i32,
}

impl Wheel {
    pub fn pixels(&mut self, delta: i16) -> i32 {
        let delta = i32::from(delta);
        if self.rest.signum() == -delta.signum() {
            self.rest = 0;
        }
        let total = self.rest + delta;
        self.rest = total % PIXEL;
        total / PIXEL
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turned(deltas: &[i16]) -> Vec<i32> {
        let mut wheel = Wheel::default();
        deltas.iter().map(|&delta| wheel.pixels(delta)).collect()
    }

    #[test]
    fn a_notch_is_ten_pixels() {
        assert_eq!(turned(&[120, -120, 240]), [10, -10, 20]);
        assert_eq!(turned(&[i16::MAX, i16::MIN]), [2730, -2730]);
    }

    #[test]
    fn small_turns_add_up() {
        assert_eq!(turned(&[5; 12]).iter().sum::<i32>(), 5);
        assert_eq!(turned(&[-30, -30]), [-2, -3]);
    }

    #[test]
    fn turning_back_starts_afresh() {
        assert_eq!(turned(&[11, -11, -1, 12]), [0, 0, -1, 1]);
    }
}
