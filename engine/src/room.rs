//! Shoebox room: early reflections as image sources, with levels that follow from volume and decay time.

use std::f32::consts::PI;

use realfft::num_complex::Complex32;

pub const SPEED_OF_SOUND: f32 = 343.0;
/// Images of order one (6) and two (18).
pub const IMAGES: usize = 24;
/// Largest factor by which a room can be scaled.
pub const MAX_SIZE: f32 = 2.0;
/// Sources are kept this far from the walls when their reflections are computed.
const MARGIN: f32 = 0.3;
/// Share of the energy that a wall scatters in all directions instead of mirroring it.
const SCATTER: f32 = 0.5;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum RoomKind {
    /// No room at all: anechoic.
    Off,
    #[default]
    Studio,
    Living,
    Chamber,
    Hall,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RoomConfig {
    pub kind: RoomKind,
    /// Scales the dimensions.
    pub size: f32,
    /// Scales the decay time.
    pub decay: f32,
}

impl RoomKind {
    /// Length, width and height in metres; decay times (s) at 250 Hz, 1 kHz and 6 kHz.
    fn spec(self) -> ([f32; 3], [f32; 3]) {
        match self {
            RoomKind::Off | RoomKind::Studio => ([7.6, 5.7, 3.1], [0.30, 0.24, 0.22]),
            RoomKind::Living => ([6.3, 4.5, 2.6], [0.52, 0.45, 0.36]),
            RoomKind::Chamber => ([14.3, 11.2, 7.6], [0.98, 0.98, 0.80]),
            RoomKind::Hall => ([39.0, 23.0, 14.5], [2.20, 1.95, 1.25]),
        }
    }
}

/// First-order shelf: `treble * x + (bass - treble) * lowpass(x)`.
///
/// Room colouration has corner frequencies far too low for the short filters that carry the HRTFs
/// (their tails would wrap around as distortion), so it runs as a recursive filter in front of them.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Shelf {
    pub bass: f32,
    pub treble: f32,
    /// One-pole coefficient of the low-pass.
    pub pole: f32,
}

impl Shelf {
    pub fn scaled(self, gain: f32) -> Self {
        Self { bass: self.bass * gain, treble: self.treble * gain, ..self }
    }

    /// The shelf a fraction `t` of the way to `to`.
    pub fn towards(self, to: Self, t: f32) -> Self {
        let mix = |a: f32, b: f32| a + (b - a) * t;
        Self { bass: mix(self.bass, to.bass), treble: mix(self.treble, to.treble), pole: mix(self.pole, to.pole) }
    }

    /// Filter `x` in place while gliding from this shelf to `to`.
    pub fn run(self, to: Self, state: &mut f32, x: &mut [f32]) {
        let n = 1.0 / x.len() as f32;
        let (mut t, mut d) = (self.treble, self.bass - self.treble);
        let (dt, dd) = ((to.treble - t) * n, (to.bass - to.treble - d) * n);
        for v in x {
            t += dt;
            d += dd;
            *state += to.pole * (*v - *state);
            *v = t * *v + d * *state;
        }
    }
}

/// One mirror image of the source, seen from the listener.
pub struct Image {
    pub pos: [f32; 3],
    pub distance: f32,
    /// Colour of the reflection, without the loss due to distance.
    pub shelf: Shelf,
}

pub struct Room {
    fs: f32,
    /// Wall crossings per axis for each image.
    lattice: Vec<[i32; 3]>,
    dims: [f32; 3],
    listener: [f32; 3],
    /// Seconds at 250 Hz, 1 kHz, 6 kHz.
    pub rt: [f32; 3],
    /// Mean time between wall hits, seconds.
    pub mean_free_time: f32,
    /// Share of reflected energy that arrives as diffuse sound rather than as mirror images.
    pub scatter: f32,
    /// Diffuse energy arriving per second relative to the direct sound at 1 m, extrapolated to t = 0.
    pub energy_rate: f32,
    /// Colour of the diffuse field, caused by the directivity of the source.
    pub diffuse: Shelf,
    /// Amplitude left after one wall hit, at low and high frequencies.
    wall: [f32; 2],
    /// Air absorption per bin, nepers per metre.
    air: Vec<f32>,
}

pub fn norm(v: [f32; 3]) -> f32 {
    (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
}

fn pole(corner: f32, fs: f32) -> f32 {
    1.0 - (-2.0 * PI * corner.min(0.4 * fs) / fs).exp()
}

impl Room {
    pub fn new(fs: f32, bins: usize) -> Self {
        let mut lattice = Vec::with_capacity(IMAGES);
        for order in 1..=2 {
            for x in -2i32..=2 {
                for y in -2i32..=2 {
                    for z in -2i32..=2 {
                        if x.abs() + y.abs() + z.abs() == order {
                            lattice.push([x, y, z]);
                        }
                    }
                }
            }
        }
        // ISO 9613-1 at 20 C, 50 % humidity is close to this power law: 0.1 dB/m at 8 kHz.
        let hz = |k: usize| k as f32 * fs / (2 * (bins - 1)) as f32;
        let air = (0..bins).map(|k| 0.105 / 8.686 * (hz(k) / 8000.0).powf(1.75)).collect();
        let mut room = Self {
            fs,
            lattice,
            dims: [1.0; 3],
            listener: [0.5; 3],
            rt: [0.3; 3],
            mean_free_time: 0.01,
            scatter: SCATTER,
            energy_rate: 0.0,
            diffuse: Shelf { bass: 1.0, treble: 0.39, pole: pole(770.0, fs) },
            wall: [1.0; 2],
            air,
        };
        room.configure(&RoomConfig { kind: RoomKind::Studio, size: 1.0, decay: 1.0 });
        room
    }

    /// Allocation-free, so it may run on the audio thread.
    pub fn configure(&mut self, cfg: &RoomConfig) {
        let (dims, rt) = cfg.kind.spec();
        self.dims = dims.map(|d| (d * cfg.size.clamp(0.25, MAX_SIZE)).max(2.2));
        self.rt = rt.map(|t| (t * cfg.decay).clamp(0.08, 8.0));
        let [l, w, h] = self.dims;
        self.listener = [0.38 * l, 0.47 * w, (0.45 * h).min(1.4)];
        let (volume, surface) = (l * w * h, 2.0 * (l * w + l * h + w * h));
        self.mean_free_time = 4.0 * volume / (surface * SPEED_OF_SOUND);
        self.energy_rate = 4.0 * PI * SPEED_OF_SOUND / volume;
        // Eyring: amplitude lost per wall hit so that the energy decays 60 dB in `rt`. Part of what is
        // left is scattered and reappears in the diffuse field.
        let hit = |rt: f32| (-0.5 * 0.161 * volume / (surface * rt)).exp() * (1.0 - self.scatter).sqrt();
        self.wall = [hit(self.rt[0]), hit(self.rt[2])];
    }

    /// Move a source (relative to the listener) towards the listener until it is inside the room.
    pub fn contain(&self, p: [f32; 3]) -> [f32; 3] {
        let mut scale = 1.0f32;
        for i in 0..3 {
            let limit = if p[i] > 0.0 { self.dims[i] - MARGIN - self.listener[i] } else { MARGIN - self.listener[i] };
            if p[i] / limit > 1.0 {
                scale = scale.min(limit / p[i]);
            }
        }
        p.map(|v| v * scale)
    }

    /// Image `n` of a source at `p` (relative to the listener, inside the room) that faces the listener.
    pub fn image(&self, n: usize, p: [f32; 3]) -> Image {
        let cells = self.lattice[n];
        let mut pos = [0.0; 3];
        let mut leaving = [0.0; 3];
        for i in 0..3 {
            let (c, size, s) = (cells[i], self.dims[i], p[i] + self.listener[i]);
            let odd = c.rem_euclid(2) == 1;
            let mirrored = if odd { (c + 1) as f32 * size - s } else { c as f32 * size + s };
            pos[i] = mirrored - self.listener[i];
            leaving[i] = if odd { pos[i] } else { -pos[i] };
        }
        let distance = norm(pos).max(0.1);
        let cos = -(leaving[0] * p[0] + leaving[1] * p[1] + leaving[2] * p[2]) / (distance * norm(p).max(1e-3));

        // Loudspeakers and voices are omnidirectional in the bass and beam forwards in the treble. The
        // strength is fitted so that the tail (`diffuse` is this directivity averaged over the sphere)
        // has the spectrum measured in three real studio rooms, 4 kHz about 4 dB below 1 kHz.
        let off_axis = (1.0 - cos.clamp(-1.0, 1.0)) * 0.5;
        let (at_1k, treble) = ((1.0 - 0.276 * off_axis).powi(3), (1.0 - 0.94 * off_axis).powi(3));
        let ratio = ((at_1k * at_1k - treble * treble) / (1.0 - at_1k * at_1k).max(1e-4)).max(1e-3).sqrt();

        let order: i32 = cells.iter().map(|c| c.abs()).sum();
        let [low, high] = self.wall.map(|w| w.powi(order));
        let shelf = Shelf { bass: low, treble: treble * high, pole: pole(1000.0 * ratio, self.fs) };
        Image { pos, distance, shelf }
    }

    /// Spectrum of the direct sound after `distance` metres of air.
    pub fn direct_shape(&self, distance: f32, gain: f32, shape: &mut [Complex32]) {
        for (s, a) in shape.iter_mut().zip(&self.air) {
            let x = (1.0 - a * distance * 0.125).max(0.0);
            let x = x * x;
            let x = x * x;
            *s = Complex32::new(gain * x * x, 0.0); // ~exp(-a * distance)
        }
    }
}

/// One early reflection, seen from the listener.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Reflection {
    /// Direction in the room, in degrees. The rotation of the head is not applied.
    pub azimuth: f32,
    pub elevation: f32,
    /// Length of its way to the listener, in metres.
    pub distance: f32,
    /// Amplitude on arrival at room level 1, where the direct sound from 1 m away has 1.
    pub gain: f32,
    /// Seconds between the direct sound and this reflection.
    pub delay: f32,
}

/// The walls and early reflections as the engine places them, for drawing. Creating one allocates, so it does
/// not belong on the audio thread.
pub struct RoomMap(Room);

impl RoomMap {
    pub fn new(cfg: &RoomConfig) -> Self {
        let mut room = Room::new(48_000.0, 2);
        room.configure(cfg);
        Self(room)
    }

    pub fn configure(&mut self, cfg: &RoomConfig) {
        self.0.configure(cfg);
    }

    /// Metres from the listener to the walls in front, on the left, behind and on the right.
    pub fn walls(&self) -> [f32; 4] {
        let ([l, w, _], [x, y, _]) = (self.0.dims, self.0.listener);
        [l - x, w - y, x, y]
    }

    /// Reflections of a source in the given direction, for as long as it stays inside the walls.
    pub fn reflections(&self, azimuth: f32, elevation: f32, distance: f32) -> impl Iterator<Item = Reflection> + '_ {
        let (a, e) = (azimuth.to_radians(), elevation.clamp(-90.0, 90.0).to_radians());
        let p = self.0.contain([a.cos() * e.cos(), a.sin() * e.cos(), e.sin()].map(|u| u * distance));
        (0..self.0.lattice.len()).map(move |n| {
            let Image { pos: [x, y, z], distance, shelf } = self.0.image(n, p);
            Reflection {
                azimuth: y.atan2(x).to_degrees(),
                elevation: z.atan2(x.hypot(y)).to_degrees(),
                distance,
                gain: (0.5 * (shelf.bass * shelf.bass + shelf.treble * shelf.treble)).sqrt() / distance,
                delay: ((distance - norm(p)) / SPEED_OF_SOUND).max(0.0),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_map_shows_mirror_images_behind_the_walls() {
        let map = RoomMap::new(&RoomConfig { kind: RoomKind::Studio, size: 1.0, decay: 1.0 });
        let [front, left, back, right] = map.walls();
        assert!((front + back - 7.6).abs() < 1e-4 && (left + right - 5.7).abs() < 1e-4);
        let all: Vec<_> = map.reflections(0.0, 0.0, 1.5).collect();
        assert_eq!(all.len(), IMAGES);
        // A source 1.5 m in front is mirrored by the wall behind it and by the one behind the listener.
        let at = |azimuth: f32, distance: f32| {
            all.iter().any(|r| {
                let turn = (r.azimuth - azimuth + 180.0).rem_euclid(360.0) - 180.0;
                turn.abs() < 0.01 && r.elevation.abs() < 0.01 && (r.distance - distance).abs() < 1e-3
            })
        };
        assert!(at(0.0, 2.0 * front - 1.5) && at(180.0, 2.0 * back + 1.5));
        assert!(at((2.0 * left).atan2(1.5).to_degrees(), (2.0 * left).hypot(1.5)));
        for r in &all {
            assert!((r.delay - (r.distance - 1.5) / SPEED_OF_SOUND).abs() < 1e-5);
            assert!(r.gain > 0.0 && r.gain < 1.0 / 1.5, "louder than the direct sound: {r:?}");
        }
    }
}
