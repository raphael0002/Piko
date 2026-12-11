//! The resting companion's face as a set of continuous features. Every
//! expression is a target for those features; each feature springs toward its
//! target, so changing expression *morphs* (eyes squash into happy arcs, hearts
//! swell in) instead of swapping drawings.

/// Feature indices.
pub const OPEN: usize = 0; // eye height (1 = normal)
pub const WIDTH: usize = 1; // eye width (1 = normal)
pub const SMILE: usize = 2; // eyes become ^ arcs
pub const TILT: usize = 3; // brow lid: + angry (inner corners down), - sad (outer down)
pub const HEART: usize = 4; // heart eyes
pub const STAR: usize = 5; // star eyes
pub const GX: usize = 6; // gaze x (-1..1)
pub const GY: usize = 7; // gaze y (-1 up .. 1 down)
pub const MOUTH_O: usize = 8; // little "o" mouth
pub const MOUTH_SMILE: usize = 9; // little ‿ smile
pub const WINK: usize = 10; // right eye closes into an arc
pub const ASYM: usize = 11; // one eye bigger than the other (confused)
pub const SPIN: usize = 12; // dizzy spirals
pub const TEAR: usize = 13; // a tear under one eye
pub const BLUSH: usize = 14; // pink cheeks
pub const BOUNCE: usize = 15; // hop up and down (laughing)
pub const ROLL: usize = 16; // head tilt: one eye higher than the other (curious, thinking)
pub const N: usize = 17;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Expr {
    Neutral,
    LookLeft,
    LookRight,
    LookUp,
    Happy,
    Laugh,
    Surprised,
    Wink,
    Love,
    Stars,
    Squint,
    Sleepy,
    Doze,
    Sad,
    Grumpy,
    Confused,
    Shy,
    Dizzy,
    Wave,
    /// Big bright eyes and a hop: something good happened.
    Excited,
    /// Looks up and aside, head tilted, a small "hm" mouth.
    Thinking,
    /// Squeezed eyes and a wide mouth: about to doze off.
    Yawn,
    /// Half-closed eyes, a sideways smile.
    Smug,
    /// One eye wider, head tilted: what's that?
    Curious,
}

/// Every expression, in the order the Settings preview shows them.
pub const SHOWCASE: [Expr; 21] = [
    Expr::LookLeft,
    Expr::LookRight,
    Expr::LookUp,
    Expr::Curious,
    Expr::Thinking,
    Expr::Happy,
    Expr::Excited,
    Expr::Laugh,
    Expr::Surprised,
    Expr::Wink,
    Expr::Smug,
    Expr::Love,
    Expr::Stars,
    Expr::Squint,
    Expr::Confused,
    Expr::Shy,
    Expr::Sad,
    Expr::Grumpy,
    Expr::Dizzy,
    Expr::Yawn,
    Expr::Sleepy,
];

impl Expr {
    pub fn target(self) -> [f32; N] {
        let mut t = [0.0; N];
        t[OPEN] = 1.0;
        t[WIDTH] = 1.0;
        match self {
            Expr::Neutral => {}
            Expr::LookLeft => t[GX] = -1.0,
            Expr::LookRight => t[GX] = 1.0,
            Expr::LookUp => {
                t[GY] = -1.0;
                t[GX] = 0.35;
                t[OPEN] = 1.1;
            }
            Expr::Happy => {
                t[SMILE] = 1.0;
                t[MOUTH_SMILE] = 0.6;
            }
            Expr::Laugh => {
                t[SMILE] = 1.0;
                t[MOUTH_SMILE] = 1.0;
                t[BOUNCE] = 1.0;
            }
            Expr::Surprised => {
                t[OPEN] = 1.3;
                t[WIDTH] = 1.35;
                t[MOUTH_O] = 1.0;
            }
            Expr::Wink => {
                t[WINK] = 1.0;
                t[MOUTH_SMILE] = 0.7;
            }
            Expr::Love => {
                t[HEART] = 1.0;
                t[BLUSH] = 0.8;
            }
            Expr::Stars => {
                t[STAR] = 1.0;
                t[MOUTH_SMILE] = 0.8;
                t[BOUNCE] = 0.5;
            }
            Expr::Squint => {
                t[OPEN] = 0.35;
                t[WIDTH] = 1.25;
                t[TILT] = 0.45;
                t[GX] = 0.5;
            }
            Expr::Sleepy => {
                t[OPEN] = 0.3;
                t[GY] = 0.6;
                t[TILT] = -0.35;
            }
            Expr::Doze => {
                t[OPEN] = 0.0;
                t[WIDTH] = 1.25;
                t[GY] = 0.4;
            }
            Expr::Sad => {
                t[TILT] = -0.8;
                t[GY] = 0.5;
                t[TEAR] = 1.0;
            }
            Expr::Grumpy => {
                t[TILT] = 0.9;
                t[OPEN] = 0.8;
            }
            Expr::Confused => {
                t[ASYM] = 1.0;
                t[TILT] = -0.25;
                t[MOUTH_O] = 0.45;
                t[GX] = -0.4;
            }
            Expr::Shy => {
                t[BLUSH] = 1.0;
                t[GY] = 0.8;
                t[GX] = -0.6;
                t[OPEN] = 0.75;
            }
            Expr::Dizzy => {
                t[SPIN] = 1.0;
                t[MOUTH_O] = 0.6;
            }
            Expr::Wave => {
                t[SMILE] = 1.0;
                t[MOUTH_SMILE] = 1.0;
                t[BLUSH] = 0.4;
            }
            Expr::Excited => {
                t[OPEN] = 1.25;
                t[WIDTH] = 1.15;
                t[MOUTH_SMILE] = 1.1;
                t[BOUNCE] = 0.7;
                t[BLUSH] = 0.3;
            }
            Expr::Thinking => {
                t[GX] = -0.7;
                t[GY] = -0.8;
                t[ROLL] = -0.6;
                t[TILT] = 0.2;
                t[MOUTH_O] = 0.3;
            }
            Expr::Yawn => {
                t[OPEN] = 0.25;
                t[WIDTH] = 1.2;
                t[MOUTH_O] = 1.2;
                t[TILT] = -0.3;
                t[ROLL] = 0.3;
            }
            Expr::Smug => {
                t[OPEN] = 0.55;
                t[WIDTH] = 1.15;
                t[MOUTH_SMILE] = 0.55;
                t[GX] = 0.45;
                t[ROLL] = 0.35;
            }
            Expr::Curious => {
                t[ASYM] = 0.7;
                t[ROLL] = 0.8;
                t[GX] = 0.6;
                t[OPEN] = 1.1;
            }
        }
        t
    }

    /// Spring (duration, bounce) for morphing into this expression: quick ones
    /// pop in, soft ones melt in.
    pub fn spring(self) -> (f32, f32) {
        match self {
            Expr::Surprised | Expr::Dizzy | Expr::Laugh | Expr::Stars | Expr::Excited => crate::anim::spring(0.34, 0.32),
            Expr::Sleepy | Expr::Doze | Expr::Sad | Expr::Shy | Expr::Yawn => crate::anim::spring(0.75, 0.0),
            Expr::Curious | Expr::Thinking => crate::anim::spring(0.55, 0.18),
            _ => crate::anim::spring(0.46, 0.22),
        }
    }

    /// How long an idle expression holds before relaxing (ms).
    pub fn hold_ms(self) -> u32 {
        match self {
            Expr::LookLeft | Expr::LookRight | Expr::LookUp => 1300,
            Expr::Laugh | Expr::Dizzy | Expr::Stars | Expr::Thinking => 1900,
            Expr::Yawn => 1500,
            _ => 1600,
        }
    }
}

/// Context for picking an idle expression.
pub struct Moment {
    pub hour: u32,
    /// 0 = Sunday.
    pub dow: u32,
    pub month: u32,
    pub day: u32,
}

/// Which expression to show next while resting, from a random draw.
/// Easter eggs: party eyes on Friday evenings and on New Year / Christmas,
/// sleepiness late at night, extra cheer in the morning.
pub fn idle_pick(r: u32, m: &Moment) -> Expr {
    let festive = (m.month == 12 && m.day >= 24) || (m.month == 1 && m.day == 1);
    let friday_evening = m.dow == 5 && m.hour >= 17;
    let late = m.hour < 5;
    let morning = (6..10).contains(&m.hour);
    let mut pool: Vec<(Expr, u32)> = vec![
        (Expr::LookLeft, 14),
        (Expr::LookRight, 14),
        (Expr::LookUp, 8),
        (Expr::Happy, 10),
        (Expr::Wink, 6),
        (Expr::Surprised, 5),
        (Expr::Love, 4),
        (Expr::Squint, 5),
        (Expr::Confused, 5),
        (Expr::Shy, 4),
        (Expr::Laugh, 3),
        (Expr::Sleepy, 4),
        (Expr::Dizzy, 1),
        (Expr::Curious, 6),
        (Expr::Thinking, 6),
        (Expr::Smug, 3),
        (Expr::Excited, 2),
    ];
    let mut bump = |e: Expr, w: u32| pool.iter_mut().filter(|p| p.0 == e).for_each(|p| p.1 += w);
    if late {
        bump(Expr::Sleepy, 30);
        bump(Expr::Thinking, 4); // night owl
    }
    if morning {
        bump(Expr::Happy, 12);
        bump(Expr::Laugh, 4);
        bump(Expr::Excited, 4);
    }
    if festive || friday_evening {
        bump(Expr::Laugh, 8);
        pool.push((Expr::Stars, 18));
    }
    let total: u32 = pool.iter().map(|p| p.1).sum();
    let mut x = r % total;
    for (e, w) in &pool {
        if x < *w {
            return *e;
        }
        x -= w;
    }
    Expr::Neutral
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_expression_is_distinct() {
        let all: Vec<Expr> = [Expr::Neutral, Expr::Doze, Expr::Wave].into_iter().chain(SHOWCASE).collect();
        let targets: Vec<[f32; N]> = all.iter().map(|e| e.target()).collect();
        for i in 0..targets.len() {
            for j in i + 1..targets.len() {
                assert_ne!(targets[i], targets[j], "{:?} and {:?} look the same", all[i], all[j]);
            }
        }
    }

    #[test]
    fn idle_picks_follow_the_moment() {
        let count = |m: &Moment, e: Expr| (0..1000u32).filter(|r| idle_pick(*r * 7, m) == e).count();
        let day = Moment { hour: 14, dow: 2, month: 6, day: 10 };
        let night = Moment { hour: 2, dow: 2, month: 6, day: 10 };
        let party = Moment { hour: 19, dow: 5, month: 6, day: 10 };
        let xmas = Moment { hour: 14, dow: 2, month: 12, day: 25 };
        assert!(count(&night, Expr::Sleepy) > 3 * count(&day, Expr::Sleepy), "sleepier at night");
        assert_eq!(count(&day, Expr::Stars), 0, "no party eyes on a Tuesday afternoon");
        assert!(count(&party, Expr::Stars) > 0, "party eyes on Friday evening");
        assert!(count(&xmas, Expr::Stars) > 0, "and at Christmas");
    }
}
