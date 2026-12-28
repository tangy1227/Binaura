//! What the window says about its parts. Normally one short hint once the mouse rests on something; with *Help* on
//! everything there is to say, at once, and beside the group the part belongs to so that no control gets covered.
//!
//! All texts are in this file. Numbers in them come from `SPATIALIZER.md` and `RoomKind::spec` in the engine.

use egui::{AreaState, Context, Id, LayerId, Rect, RectAlign, Response, RichText, Tooltip};
use spatializer_ui::{PadPart, ScopeView, Tokens};

use crate::editor::Layout;

/// The explanation of one part of the window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Help {
    /// For parameters the name that the host shows.
    pub name: &'static str,
    /// What it is. Has to make sense by itself, because it is also the short hint.
    pub what: &'static str,
    /// What it does to the sound, and when to use it.
    pub effect: &'static str,
    /// What the mouse can do, if there is anything.
    pub mouse: &'static str,
}

/// Seconds the mouse has to rest before a hint appears.
const DELAY: f32 = 0.5;

fn id() -> Id {
    Id::new("help")
}

pub fn is_on(ctx: &Context) -> bool {
    ctx.data(|d| d.get_temp(id())).unwrap_or(false)
}

pub fn set(ctx: &Context, on: bool) {
    ctx.data_mut(|d| d.insert_temp(id(), on));
    ctx.global_style_mut(|style| {
        style.interaction.tooltip_delay = if on { 0.0 } else { DELAY };
        style.interaction.show_tooltips_only_when_still = !on;
    });
}

/// Explain what `response` covers while the mouse is on it.
pub fn explain(response: &Response, help: &Help) {
    show(response, help, false);
}

/// The same for a large area without parts: the hint comes to the mouse and goes when the mouse moves on.
pub fn explain_area(response: &Response, help: &Help) {
    show(response, help, true);
}

fn show(response: &Response, help: &Help, area: bool) {
    let ctx = &response.ctx;
    let full = is_on(ctx);
    let (busy, still) = ctx.input(|i| (i.pointer.any_down(), i.pointer.time_since_last_movement()));
    // Out of the way while the mouse is at work.
    if busy {
        return;
    }
    if area && !full && response.hovered() && still < DELAY {
        ctx.request_repaint_after_secs(DELAY - still);
        return;
    }
    let mut tip = if response.enabled() { Tooltip::for_enabled(response) } else { Tooltip::for_disabled(response) };
    if !tip.popup.is_open() {
        return;
    }
    let tokens = Tokens::get(ctx);
    if full {
        let (group, align) = beside(response, &tokens);
        tip.popup = tip.popup.anchor(group).align(align);
    } else if area {
        tip = tip.at_pointer();
    }
    let width = tokens.space(if full { 40.0 } else { 32.0 });
    tip.gap(tokens.space(1.0)).width(width).show(|ui| {
        ui.set_max_width(width);
        ui.spacing_mut().item_spacing.y = tokens.space(0.75);
        let (p, size) = (tokens.palette, tokens.type_scale);
        let mut line = |text: &str, size: f32, ink| {
            if !text.is_empty() {
                ui.label(RichText::new(text).font(tokens.font(size)).color(ink));
            }
        };
        if full {
            line(help.name, size.title * 0.9, p.ink);
        }
        line(help.what, size.label, p.ink);
        if full {
            line(help.effect, size.label, p.ink.gamma_multiply(0.75));
            // A new line starts with a new item, never inside one or with the dot.
            let items: Vec<String> = help.mouse.split(" · ").map(|item| item.replace(' ', "\u{a0}")).collect();
            line(&items.join("\u{a0}· "), size.caption, p.ink_muted);
        }
    });
}

/// The group a part belongs to, and the side of it where an explanation covers nothing you may want to use next.
fn beside(response: &Response, tokens: &Tokens) -> (Rect, RectAlign) {
    let (ctx, at) = (&response.ctx, response.rect);
    if response.layer_id != LayerId::background() {
        let popup = AreaState::load(ctx, response.layer_id.id).map_or(at, |area| area.rect());
        return (Rect::from_x_y_ranges(popup.x_range(), at.y_range()), RectAlign::LEFT_START);
    }
    let parts = Layout::new(ctx.content_rect(), tokens);
    let place = parts.pad.union(parts.strip);
    let signal = parts.scope.union(parts.trace).union(parts.limiter);
    match at.center() {
        c if parts.panel.contains(c) => (Rect::from_x_y_ranges(at.x_range(), parts.panel.y_range()), RectAlign::TOP_START),
        c if place.contains(c) => (place, RectAlign::RIGHT_START),
        c if signal.contains(c) => (signal, RectAlign::LEFT_START),
        _ => (at, RectAlign::BOTTOM_START),
    }
}

#[cfg(target_os = "macos")]
macro_rules! alt {
    () => {
        "Option"
    };
}
#[cfg(not(target_os = "macos"))]
macro_rules! alt {
    () => {
        "Alt"
    };
}

const SLIDER_MOUSE: &str = "Drag or click · Shift: fine · Wheel: small steps · Double-click: reset";
const STRIP_MOUSE: &str = concat!("Drag or click · Shift: fine · ", alt!(), ": snap to 15° · Wheel: small steps · Double-click: reset");
const PAD_MOUSE: &str = concat!("Drag or click · Shift: fine · ", alt!(), ": snap · Wheel: turn · Double-click: reset");
const CHANNEL_MOUSE: &str = concat!("Drag · Shift: fine · ", alt!(), ": snap to 15° · Double-click: reset");
const SWITCH_MOUSE: &str = "Click to switch on or off";
const CHOICE_MOUSE: &str = "Click to choose";

// ---------------------------------------------------------------------------------------------------------- header

pub const STEREO: Help = Help {
    name: "Stereo to binaural",
    what: "A stereo track goes in as two sources, L and R. What comes out is made for headphones.",
    effect: "Binaural means that each ear gets what it would hear in the room. On speakers most of the 3D effect is lost; Mix Mode is the better choice if the track also has to work there.",
    mouse: "",
};
pub const MONO: Help = Help {
    name: "Mono to binaural",
    what: "A mono track goes in as one source. What comes out is made for headphones.",
    ..STEREO
};
pub const LISTENING_TO_RAW: Help = Help {
    name: "Raw input",
    what: "You hear the track as it came in. Click A/B to hear the plugin again.",
    effect: "The settings can be changed meanwhile, but you only hear them in B. The scope and the meters show what you hear. Go back to B before you export: an export plays what is chosen here.",
    mouse: "",
};

macro_rules! compare {
    () => {
        "A and B play in step, so you can switch while listening. The louder one easily seems better: set Gain so that both are equally loud before you judge."
    };
}
const COMPARE_MOUSE: &str = "Click anywhere on A/B to switch · In automation: Bypass";
pub const RAW: Help = Help {
    name: "A: raw input",
    what: "Plays the track as it came in: no 3D, no Gain, no limiter.",
    effect: concat!(compare!(), " Go back to B before you export."),
    mouse: COMPARE_MOUSE,
};
pub const PROCESSED: Help = Help {
    name: "B: processed",
    what: "Plays the track as the plugin makes it, with all settings.",
    effect: compare!(),
    mouse: COMPARE_MOUSE,
};

pub const HELP: Help = Help {
    name: "Help",
    what: "Explains every part of this window while the mouse is on it.",
    effect: "On: what a part is, what it does to the sound and what the mouse can do. Off: one short hint after the mouse has rested for a moment.",
    mouse: SWITCH_MOUSE,
};
pub const LISTENER: Help = Help {
    name: "Listener",
    what: "Whose ears the sound is made for, and how the head is turned.",
    effect: "Everyone hears direction a little differently. If sounds seem to come from behind or from inside your head, look here.",
    mouse: "Click to open",
};

// ------------------------------------------------------------------------------------------------------------- pad

const SOURCE: Help = Help {
    name: "Source",
    what: "The middle of your track, halfway between L and R. Drag it to move the sound around your head.",
    effect: "Its direction is the direction you hear (Azimuth): up is in front of you, left is on your left. Further out is further away (Distance): quieter, with more of the room. A short line on the dot points up or down when Elevation is not 0°.",
    mouse: PAD_MOUSE,
};
const SOURCE_MONO: Help = Help { what: "Your track. Drag it to move the sound around your head.", ..SOURCE };
const LEFT: Help = Help {
    name: "L: left channel",
    what: "Where you hear the left channel of your track. Drag it to change the stereo width.",
    effect: "Further away from R is wider, closer is narrower. The ring shows how loud this channel is right now. To move both channels together, drag the orange dot.",
    mouse: CHANNEL_MOUSE,
};
const RIGHT: Help = Help {
    name: "R: right channel",
    what: "Where you hear the right channel of your track. Drag it to change the stereo width.",
    effect: "Further away from L is wider, closer is narrower. The ring shows how loud this channel is right now. To move both channels together, drag the orange dot.",
    mouse: CHANNEL_MOUSE,
};
const SPREAD: Help = Help { what: "The angle between the left and the right channel. Drag L or R to change it.", mouse: "", ..WIDTH };
const HEAD: Help = Help {
    name: "You",
    what: "Your head from above, with the nose to the front.",
    effect: "The sound is placed around it. Under Listener you can turn the head and choose its size and its ears.",
    mouse: "",
};
const ECHO: Help = Help {
    name: "Reflection",
    what: "Sound that reaches you by way of a wall, drawn where it seems to come from.",
    effect: "Reflections tell your ears how far away a sound is and help it to leave your head. A bigger dot is a stronger reflection, and it lights up when the sound arrives. Room Level, Size and Decay change them.",
    mouse: "",
};
const WALLS: Help = Help {
    name: "Walls",
    what: "The walls of the room from above. Choose the room and its size below.",
    effect: "They look bent because the pad squeezes large distances. If you place the sound beyond a wall, it gets quieter, but its reflections stay as they are at the wall.",
    mouse: "",
};
const READOUT: Help = Help {
    name: "Position in numbers",
    what: "Where the sound is: direction, distance, and the stereo width of a stereo track.",
    effect: "The height is shown as well when it is not at ear level.",
    mouse: "",
};
const FLOOR: Help = Help {
    name: "Position",
    what: "The space around your head from above. Click or drag to place the sound.",
    effect: "Up is in front of you, left is on your left (Azimuth). The rings show the distance in metres (Distance): further out is quieter and has more of the room.",
    mouse: PAD_MOUSE,
};

pub fn pad(part: PadPart, mono: bool, locked: bool) -> Help {
    const LOCKED: &str = "The sound stays on its ring, and only its direction (Azimuth) changes: up is in front of you, left is on your left. To set the distance here as well, click the lock next to Distance.";
    match part {
        PadPart::Source if locked => Help { what: "Drag it to move the sound around your head. Its distance is locked.", effect: LOCKED, ..SOURCE },
        PadPart::Floor if locked => Help { what: "Click or drag to set the direction. The distance is locked.", effect: LOCKED, ..FLOOR },
        PadPart::Source if mono => SOURCE_MONO,
        PadPart::Source => SOURCE,
        PadPart::Left => LEFT,
        PadPart::Right => RIGHT,
        PadPart::Spread => SPREAD,
        PadPart::Head => HEAD,
        PadPart::Echo => ECHO,
        PadPart::Walls => WALLS,
        PadPart::Readout => READOUT,
        PadPart::Floor => FLOOR,
    }
}

pub const ELEVATION: Help = Help {
    name: "Elevation",
    what: "How high the sound is: 0° is ear level, +90° is above your head, −90° is below you.",
    effect: "You hear height mostly in the treble, so it works best with bright sounds and hardly with bass. If you cannot hear it well, try Cue Contrast and Ear Size under Listener. Mix Mode has no height.",
    mouse: STRIP_MOUSE,
};

// ---------------------------------------------------------------------------------------------------------- signal

const SAMPLES: Help = Help {
    name: "Samples",
    what: "Draws the sound you hear as dots. Straight up: the same in both ears. Towards L or R: louder in that ear.",
    effect: "A wide cloud is normal here, because a sound at the side reaches your ears at different times. Dots below the L and R lines are out of phase: the ears get opposite signals. The inner arc is 12 dB below the outer one.",
    mouse: "",
};
const LEVEL_VIEW: Help = Help {
    name: "Level",
    what: "Shows how the sound is spread between your ears. A narrow spike is close to mono, a broad shape is wide.",
    effect: "It moves more calmly than the dots, which makes it easier to compare A with B or one setting with another. Straight up is the same in both ears; below the L and R lines is out of phase.",
    mouse: "",
};
const LISSAJOUS: Help = Help {
    name: "Lissajous",
    what: "Draws your left ear against your right one. An upright line is mono; the rounder the cloud, the wider the sound.",
    effect: "A line towards L or R is a sound in that ear only. A flat, sideways cloud is out of phase and disappears when it is played in mono.",
    mouse: "",
};

pub fn view(view: ScopeView) -> &'static Help {
    match view {
        ScopeView::Samples => &SAMPLES,
        ScopeView::Level => &LEVEL_VIEW,
        ScopeView::Lissajous => &LISSAJOUS,
    }
}

/// For the button that chooses the view.
pub fn view_button(of: ScopeView) -> Help {
    Help { mouse: "Click to choose this view", ..*view(of) }
}

pub const CORRELATION: Help = Help {
    name: "Correlation",
    what: "How alike your two ears are, over the last 8 seconds.",
    effect: "+1: the same in both, which is mono. Around 0: wide. Below 0 (red): parts of the sound disappear when it is played in mono. Low values are normal for 3D sound on headphones. They matter if the track is also played on a single speaker.",
    mouse: "",
};
pub const METERS: Help = Help {
    name: "Meters",
    what: "The peak level at your left and right ear, in dB below full scale.",
    effect: "0 dB is the most a digital signal can hold. The marks on top turn red when the sound has reached it, which you may hear as distortion.",
    mouse: "Click: put the red marks out",
};
/// The bar beside the meters. Without the limiter there is nothing to see, and this says why.
pub fn limiting(works: bool, raw: bool) -> Help {
    Help {
        name: "Limiter meter",
        what: match (works, raw) {
            (true, _) => "How many dB the limiter turns the sound down right now. The bar grows from the top.",
            (false, true) => "The raw input does not go through the limiter, so there is nothing to show.",
            (false, false) => "The limiter is off, so there is nothing to show. Switch it on below.",
        },
        effect: "An empty bar is good: nothing has to be turned down. Now and then a few dB are normal for loud tracks and close sounds. If the bar never goes away, lower Gain or move the sound away. The white line keeps the most of the last second. This scale is finer than the one of L and R.",
        mouse: "",
    }
}
pub const PEAK: Help = Help {
    name: "Peak",
    what: "The highest level of the last moments, at the louder ear.",
    effect: "It turns red when the sound has reached full scale. Then lower Gain or switch the limiter on, and click the meters to put the red out.",
    mouse: "",
};

// --------------------------------------------------------------------------------------------------------- controls

pub const SOURCE_GROUP: Help = Help {
    name: "Source",
    what: "Where your track is heard. The pad above shows the same.",
    effect: "Direction is set on the pad, height on the strip next to it.",
    mouse: "",
};
pub const DISTANCE: Help = Help {
    name: "Distance",
    what: "How far away the sound is. On the pad: how far the dot is from your head.",
    effect: "Closer is louder and drier, further away is quieter and has more of the room. Within arm's reach, a sound at the side is much louder in the near ear. Without a room, distance is little more than loudness.",
    mouse: SLIDER_MOUSE,
};
pub const DISTANCE_LOCK: Help = Help {
    name: "Distance lock",
    what: "Keeps the distance as it is while you move the sound on the pad.",
    effect: "While it is shut, dragging and clicking on the pad only change the direction, and the sound stays on its ring. The slider and automation can still change the distance. The lock is saved with your project.",
    mouse: "Click to lock or unlock",
};
pub const WIDTH: Help = Help {
    name: "Stereo Width",
    what: "The angle between the left and the right channel. On the pad: drag L or R.",
    effect: "0° puts both in one place, like a mono sound. 60° is like two speakers in front of you. At 180° they are on opposite sides of your head.",
    mouse: SLIDER_MOUSE,
};
pub const WIDTH_OF_MONO: Help = Help { what: "Only for stereo tracks. This track is mono, so there is just one source.", mouse: "", ..WIDTH };
pub const DOPPLER: Help = Help {
    name: "Doppler",
    what: "Bends the pitch while the sound comes closer or moves away, like a passing car.",
    effect: "You only hear it while Distance changes, so it is for fly-bys and other movement. It also delays far sounds by the time they take to reach you. Leave it off for music that has to stay in tune and in time.",
    mouse: SWITCH_MOUSE,
};

pub const ROOM_GROUP: Help = Help {
    name: "Room",
    what: "The room around you: reflections from its walls, and the reverb after them.",
    effect: "A room lets you hear how far away the sound is and brings it out of your head. More of it also means less clarity.",
    mouse: "",
};
pub const NO_ROOM: Help = Help {
    name: "Off (no room)",
    what: "Only the sound itself, without walls and reverb.",
    effect: "The clearest choice, but the sound easily seems to be inside your head. Good for tracks that have their own reverb, and together with Mix Mode.",
    mouse: CHOICE_MOUSE,
};
pub const STUDIO: Help = Help {
    name: "Studio",
    what: "A small, well damped room of 7.6 × 5.7 m. The reverb lasts about a quarter of a second.",
    effect: "Adds space and distance while the sound stays clear. A good start for most tracks.",
    mouse: CHOICE_MOUSE,
};
pub const LIVING: Help = Help {
    name: "Living Room",
    what: "A living room of 6.3 × 4.5 m. The reverb lasts almost half a second.",
    effect: "Livelier than the studio: you notice that the sound is in a room.",
    mouse: CHOICE_MOUSE,
};
pub const CHAMBER: Help = Help {
    name: "Chamber Hall",
    what: "A hall for small ensembles, 14 × 11 m. The reverb lasts about a second.",
    effect: "Clearly a hall, without the long tail of a big one. For voices, strings and other acoustic instruments.",
    mouse: CHOICE_MOUSE,
};
pub const HALL: Help = Help {
    name: "Concert Hall",
    what: "A large hall of 39 × 23 m. The reverb lasts about two seconds.",
    effect: "Wide and spacious, but fast rhythms blur. Lower Room Level or Room Decay if it gets too much.",
    mouse: CHOICE_MOUSE,
};
pub const ROOM_LEVEL: Help = Help {
    name: "Room Level",
    what: "How loud the room is next to the sound itself. 0 dB is what a real room would do.",
    effect: "Up: more spacious and further away. Down: clearer and closer.",
    mouse: SLIDER_MOUSE,
};
pub const ROOM_SIZE: Help = Help {
    name: "Room Size",
    what: "How big the room is. 100 % is its natural size.",
    effect: "Larger: reflections come later and the reverb is softer. Smaller: they come sooner and are louder. The walls on the pad move along.",
    mouse: SLIDER_MOUSE,
};
pub const ROOM_DECAY: Help = Help {
    name: "Room Decay",
    what: "How long the reverb lasts. 100 % is natural for this room, 200 % is twice as long.",
    effect: "Longer sounds bigger, but also more blurred. Shorter keeps words and rhythms clear.",
    mouse: SLIDER_MOUSE,
};
/// The three sliders above have nothing to do without a room.
pub fn without_room(help: Help) -> Help {
    Help { what: "Only with a room: choose one above.", mouse: "", ..help }
}

pub const OUTPUT_GROUP: Help = Help {
    name: "Output",
    what: "The last steps before the sound goes back to your DAW.",
    effect: "",
    mouse: "",
};
pub const MIX_MODE: Help = Help {
    name: "Mix Mode",
    what: "For placing parts in a mix: the tone stays the same in every direction and survives mono.",
    effect: "You give up height and front/back; left and right remain. Use it when the mix also has to work on speakers, best with the room Off. Leave it off for 3D on headphones.",
    mouse: SWITCH_MOUSE,
};
pub const GAIN: Help = Help {
    name: "Gain",
    what: "How loud the processed sound is.",
    effect: "It comes before the limiter, so turning it up makes the limiter work harder. A (raw) is not affected: use Gain to make A and B equally loud.",
    mouse: SLIDER_MOUSE,
};
pub const LIMITER: Help = Help {
    name: "Limiter",
    what: "Turns peaks down before they clip. The number and the bar next to the meters show by how much.",
    effect: "It keeps the output 1 dB below full scale, which matters most for loud tracks and close sounds. If it works all the time, lower Gain or move the sound away.",
    mouse: SWITCH_MOUSE,
};

// ---------------------------------------------------------------------------------------------------- listener panel

pub const EARS_GROUP: Help = Help {
    name: "Ears",
    what: "Whose ears the sound is made for.",
    effect: "Your outer ears colour every sound according to its direction. That is how you tell front from back and up from down. These settings bring the plugin's ears closer to yours.",
    mouse: "",
};
pub const AVERAGE: Help = Help {
    name: "Average human",
    what: "The average of 93 people's ears. The better choice for most listeners.",
    effect: "In a test with 50 other people it came closer to their own ears than the dummy head did.",
    mouse: CHOICE_MOUSE,
};
pub const KU100: Help = Help {
    name: "KU100 dummy head",
    what: "The ears of a dummy head for recording (Neumann KU100), as they were measured.",
    effect: "Try both with a sound in front of you, and keep the one that stays in front.",
    mouse: CHOICE_MOUSE,
};
pub const CONTRAST: Help = Help {
    name: "Cue Contrast",
    what: "How strongly the ears colour the sound by direction.",
    effect: "More makes front, back and height clearer, but the tone less natural. Raise it if sounds in front of you seem to come from behind or from inside your head.",
    mouse: SLIDER_MOUSE,
};
pub const HEAD_SIZE: Help = Help {
    name: "Head Size",
    what: "How big your head is. A bigger head means a longer delay between the two ears.",
    effect: "Raise it if sounds at the side do not quite reach the side, lower it if they seem too far out.",
    mouse: SLIDER_MOUSE,
};
pub const EAR_SIZE: Help = Help {
    name: "Ear Size",
    what: "How big your ears are. Bigger ears colour the sound at lower frequencies.",
    effect: "Try it if height or front and back are hard to tell apart: play something bright, move Elevation, and keep the setting that rises most clearly.",
    mouse: SLIDER_MOUSE,
};

pub const HEAD_GROUP: Help = Help {
    name: "Head position",
    what: "How your head is turned in the room.",
    effect: "The sound and the room stay where they are, so everything moves the other way around you.",
    mouse: "",
};
const TURNS: &str = "The sound and the room stay where they are, so everything moves the other way around you. Meant for automation; leave it at 0° otherwise.";
pub const YAW: Help = Help { name: "Head Yaw", what: "Turns your head. Positive is to the left.", effect: TURNS, mouse: SLIDER_MOUSE };
pub const PITCH: Help = Help { name: "Head Pitch", what: "Nods your head. Positive is up.", effect: TURNS, mouse: SLIDER_MOUSE };
pub const ROLL: Help = Help { name: "Head Roll", what: "Tilts your head. Positive is towards the right shoulder.", effect: TURNS, mouse: SLIDER_MOUSE };
