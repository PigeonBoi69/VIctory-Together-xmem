//! The overlay menu's Cheats tab (`VICTORY_CHEATS`, off by default;
//! `crate::mp_feed`): story-mode cheats made by the game's own
//! functions, on the game's own update, only when the user clicks.
//!
//! The game ships a code-side cheat table that its release build can no
//! longer reach (`+0x3013500` compares typed codes against an empty list;
//! the effects at `+0x63b6d10` are intact): the heal at `+0x30119e0`, the
//! wanted level up/down at `+0x3011bd0`/`+0x3011c10`, the weather at
//! `+0x3011cb0`, vehicles at `+0x3011ce0..`. Its entry hands the chosen cheat
//! to the game's task queue 4 (`+0x2e5b80` with a closure), which runs it
//! later on the game's update; so do we. The cheats' wrappers are not called
//! (they post a feed text that is in no text database, and mark a "cheat
//! used" state): we call the game functions inside them.
//!
//! | cheat | the game's function (image offsets) |
//! |---|---|
//! | Heal | `+0x2b83c90(ped)`: the health component's refill (its regeneration `+0x8fbb50` and respawn `+0x2816b80` call it), unless `+0x4e3fa30(id)` says no (the cheat's own guard). Read back: the component (`+0x1a596c0(ped, 0)`) +0x40 (health) and +0x38 (most) |
//! | Clear wanted | `+0x2367480(ped, 0, 1, 1, 1)`: set wanted level, which with 0 runs the clear `+0x2367780` |
//! | Wanted +1 / -1 | `+0x2367300(ped)` / `+0x2367cb0(ped)`. Read back: `+0x4f68b80(id)` +0x5f2c |
//! | Repair vehicle | the heal cheat's vehicle part: `+0x1d1b1c0(vehicle)`, then `+0x3d2e580` on each part of `+0x50572a0(id)` (+0xc4 count, +0xc8 list, 0x14 each) |
//! | Next weather | `+0x23720a0()`. Read back: `+0xab46190` / `+0xab46194` (the weather types blended from and to) |
//! | Time of day | `+0x30139e0(hour, 0, 0)`: the clock moved on to that hour, the date a day on when the hour has passed (what scripts skipping time reach through `+0x3cde620`), then set by `+0x1ab9b20` (also what loading a save calls, `+0x2880d50`). Read back: `+0xab5cdd0` hours, +4 minutes |
//! | Spawn a cheat vehicle | `+0x3011d30(model hash)`: the spawner cheats 7-15 call (their wrappers, compared at load, hold the hashes; 12 is 7's model again). It looks the model up (`+0x0bf810`), has it loaded at once (`+0x3b25440`) and, with more than 4 free slots in the pool `[+0xabbe8c8]` (+0xc minus +0x10), makes the vehicle 10 m in front of the player and 2 m up. Cheats 7 and 10 keep their wrappers' guard (not while `+0x98f78a9` is set or the player's vehicle's kind, +0xfa, is 12-14). Read back: the model index (`+0x0bf810`), the pool's free slots before and after |
//! | Add cash | the game's reward packages (`[+0xabb81f8]`, looked up by `+0x312600`): one whose only output is cash (item 0x7c407083), with no inputs, conditions or requirements, given to the player's inventory (`+0x2ede700`) as `+0x332fdd0` gives a package: `+0x1bdfa40(inventory, &id, &request, &flags)`, the request a `+0x670ed20` one (its transaction, `+0x1ce8d10`, adds the outputs). As many times as reach $100,000, at most 20. Read back: cash in the areas 0x96f2de61 and 0x545aa73a (`+0x2ee6510(inventory id, area)`, what the game's own payments read), the transaction ids (`[+0xab3cd80]`: refused) |
//! | God mode | while on, the heal's refill (`+0x2b83c90`, with its guard) whenever the health is below its most, at most every 250 ms on the game's update. Read back: the health before and after the last refill, how many so far |
//!
//! The player's ped is `[+0xab56e38]` (what every cheat acts on), the player's
//! vehicle `[+0xab760c8]`; an entity's id is at +0x9c. Every function and
//! the instructions that name these globals are compared at load, as the
//! loader left them (its TLS pass turns each `mov r64, gs:[0x58]` into a
//! call to a thunk, `victory_loader::same_code`): a cheat whose bytes
//! differ (another build) is not offered, the tab says which function and
//! the log the first offset that differs. The title's thread-local block
//! is read as the redirected code reads it, `TLS array[loader's index]`.
//! A click is handed to the game only on a thread of the game's that has
//! its task queues (the queue function would otherwise run it at once, at a
//! random point), or made at once on the game's update thread, which calls
//! in through the settings update hook ([`update_point`]); and only while
//! the tab is on. The threads with the queues are found by hooking the
//! game's own task-queue function (`victory_loader::queue_hook`,
//! [`queue_point`]): whoever calls it has them.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::time::Duration;

use crate::mp_feed::{self as feed, Cheat, Outcome};

use crate::mp_hooks::peek;

/// `[+0xab56e38]`: the player's ped.
const PLAYER_PED: usize = 0xab5_6e38;
/// `[+0xab760c8]`: the player's (current) vehicle.
const PLAYER_VEHICLE: usize = 0xab7_60c8;
/// The id of an entity, in it.
const ENTITY_ID: usize = 0x9c;
/// The task queue the game's cheats go to.
const PHASE: i32 = 4;

/// `+0x2e5b80(phase, closure)`: runs the closure on the game's task queue
/// `phase` (at once when the thread has no queues, or is in that phase).
const RUN_IN_PHASE: usize = 0x2e_5b80;
/// `+0xab56e40[phase]`: the phase whose queue the queue function takes
/// when the thread has none of its own for `phase` (-1: none; then it runs
/// the closure at once).
const PHASE_FALLBACK: usize = 0xab5_6e40;
/// A closure's manager that copies a 4-byte capture.
const COPY_U32: usize = 0x13b_41f0;
/// `ret`.
const NOTHING: usize = 0x4380;
const HEAL_GUARD: usize = 0x4e3_fa30;
const REFILL_HEALTH: usize = 0x2b8_3c90;
const HEALTH_OF: usize = 0x1a5_96c0;
const SET_WANTED: usize = 0x236_7480;
const WANTED_UP: usize = 0x236_7300;
const WANTED_DOWN: usize = 0x236_7cb0;
const WANTED_OF: usize = 0x4f6_8b80;
/// The wanted level in the component [`WANTED_OF`] gives.
const WANTED_LEVEL: usize = 0x5f2c;
const REPAIR_VEHICLE: usize = 0x1d1_b1c0;
const VEHICLE_PARTS: usize = 0x505_72a0;
const REPAIR_PART: usize = 0x3d2_e580;
const NEXT_WEATHER: usize = 0x237_20a0;
const WEATHER_FROM: usize = 0xab4_6190;
const WEATHER_TO: usize = 0xab4_6194;
/// The weather types' list: its count (the first dword) is what "next weather" divides
/// by (`div dword [rip+...]` at +0x31 of it, the same address it loads into r11); 0 while
/// the game loads, when stepping would divide by zero (seen 2026-12-03).
const WEATHER_TYPES: usize = 0xab4_5e80;
/// `+0x30139e0(hours, minutes, seconds)`: the clock moved on to that time
/// (a day later when it is earlier than now), then set (`+0x1ab9b20`, its
/// thunk `+0x3013920`). Scripts reach it through `+0x3cde620`.
const ADVANCE_CLOCK: usize = 0x301_39e0;
/// The clock's time of day: hours, minutes, seconds (u32 each).
const CLOCK_TIME: usize = 0xab5_cdd0;

/// The ped spawn (the multiplayer mod's test; the chain was read from the running
/// game's code, `docs/multiplayer-code-notes.md`, and is unverified until a log
/// shows it working).
///
/// `+0xdc3fb0(model index, &position, brain or null, &request, flag) -> ped`: creates
/// the ped (`+0x24a5cf0`), sets it up at the position and returns it (null: not made).
const SPAWN_PED: usize = 0xdc_3fb0;
/// The model's "variation descriptor" (12 bytes), prepared as the game's player creation does it
/// before its spawn: `+0x5b56080(&desc, index, 0)`; then `+0x5b56120(index, 0)` gives the model's
/// first variation record (null: none), and with it `+0x75e940(&desc, index, record[0])` makes
/// the descriptor proper; then `+0x5bafa20(&buf, index, &desc, 1)`. The spawn takes the
/// descriptor as its second argument (the player builder's fourth), where the first versions
/// passed a *position*: the game then used the position's bytes as a key into a table, got -1
/// and crashed reading through it (2026-12-02, at `+0x3e22fff`). The position goes only in the
/// request's matrix.
const VARIATION_DESC: usize = 0x5b5_6080;
const VARIATION_LOOKUP: usize = 0x5b5_6120;
const VARIATION_KEY: usize = 0x75_e940;
const VARIATION_REQUEST: usize = 0x5ba_fa20;
/// Whether a model's variation (its descriptor) has its assets in: `+0x32ac60(model, &desc, 0)`;
/// the game's ped creation from a request (`+0x3b6a750`) asks it before it asks for them.
const VARIATION_READY: usize = 0x32_ac60;
/// Whether a model is loaded: `+0x4f16110(model)` (its entry in the game's map of requested models
/// at `+0x74fc280` and that entry's asset in); `VARIATION_READY` asks it first.
const MODEL_LOADED: usize = 0x4f1_6110;
/// The release of a variation request (`+0x5da07d0(&request)`): the player's creation calls it
/// right after its spawn. Requests never released hold their variation instances (`+0x2364b20`
/// counts them against a budget), which is the suspect for variations that never load again.
const VARIATION_RELEASE: usize = 0x5da_07d0;

/// `+0x52ae150(ped, &world position (four floats), update, flag, stack byte)`: the game's own
/// "put a ped here": cuts the position into the ped's cell (ped+0x70), tells the world the ped
/// moved. Its player creation calls it as `(ped, &position, 1, 1, 0)`.
const PUT_PED: usize = 0x52a_e150;
/// `[+0xabb6918]`: the ped pool: +0 the storage, +8 the element size, +0xc the capacity (u32 each).
const PED_POOL: usize = 0xabb_6918;
/// How near a pedestrian has to be to be taken (metres), and how often it is put back.
const PULL_RANGE_M: f32 = 30.0;
const PULL_EVERY_MS: u64 = 100;
/// The closure capture of a pull's re-placement (no cheat's code).
const PULL_TICK: u32 = 0xffff_fffd;
/// The closure capture of the multiplayer world sync's turn ([`world_tick`]).
const WORLD_TICK: u32 = 0xffff_fffc;
/// The closure capture of the multiplayer car sync's turn ([`car_tick`]).
const CAR_TICK: u32 = 0xffff_fffb;
const CAR_EVERY_MS: u64 = 40;
const WORLD_EVERY_MS: u64 = 250;

/// `+0x24a6520(model index, &position, &request) -> ped`: the game's complete ped spawn (what its
/// player creation calls): it makes the ped's "intelligence" object from its own pool, calls
/// [`SPAWN_PED`] with it, then `+0x104bc70` finishes the ped (and makes it the player only for
/// a request whose flag byte, request+9, has bit 1 set and bit 0 clear: ours is 0). The first
/// try called [`SPAWN_PED`] alone with no such object: the ped was made and placed but never
/// drawn (its +0x28 stayed empty, where 66 of 70 pedestrians have a pointer; 2026-12-02).
const PED_SPAWN_FULL: usize = 0x24a_6520;
const PED_FINISH: usize = 0x104_bc70;
/// `+0x5f30e0(model index) -> bool`: bit 3 of the model info's flag byte (what the game's own
/// population wrapper asks first; the player's model has it clear, so it is only logged).
const MODEL_READY: usize = 0x5f_30e0;
/// The request's default initialisers, as the game's player builder (`+0x2363a00`)
/// calls them: at request+0x54, request+0x84, and the request itself.
const REQUEST_INIT_54: usize = 0x51e_87f0;
const REQUEST_INIT_84: usize = 0x55f_ef0;
const REQUEST_INIT: usize = 0x87_f790;
/// `[+0xabbeef0]`: the game's configuration; `[[+0x20]+0x390]` is the first main
/// character's model hash (the second's is +0x3a0), what its player creation passes.
const CONFIG_ROOT: usize = 0xabb_eef0;
/// The cell the world is cut into (metres), as the ped's own position is kept.
const CELL_M: f32 = 32.0;
/// How far in front of the player the test ped is made (metres).
const TEST_PED_AHEAD: f32 = 4.0;
/// At most this many test peds a run (each takes a slot of the ped pool).
const TEST_PEDS_MAX: u32 = 40;

/// `+0x3011d30(model hash)`: the dormant cheats' vehicle spawner (cheats
/// 7-15 of the table at `+0x63b6d10` call it with a 64-bit model hash). It
/// looks the model up ([`MODEL_LOOKUP`]), asks for it to be loaded at once
/// (`+0x3b25440`) and, when the pool [`SPAWN_POOL`] has more than 4 free
/// slots and the model is loaded, has the vehicle made (`+0x7920b0`) 10 m
/// in front of the player (the ped's forward vector, +0x50, times 10) and
/// 2 m up. It starts with the cheats' per-frame notice `+0x30119a0` (an
/// interface of `[+0xa922f98]`, its vtable +0x30 then +0x180, at most once
/// a frame; what it records was not traced).
const SPAWN_VEHICLE: usize = 0x301_1d30;
/// `+0x0bf810(hash, &index, 0)`: the model registry's lookup (the hash map
/// at `+0x76d5cd0`): the model index (low 22 bits; all ones: none) and the
/// model's info (`+0x4e929d0`), or null.
const MODEL_LOOKUP: usize = 0x0b_f810;
/// `+0x3b25440(&request, model index)`: asks for a model to be loaded (the request is a 16-bit
/// handle the caller keeps); `+0x51e7ff0(&request)`: whether it is loaded now (what the
/// spawner's `+0x3b254c0` jumps to); `+0x52d56f0(&request)`: lets it go.
const MODEL_REQUEST: usize = 0x3b2_5440;
const MODEL_REQUEST_READY: usize = 0x51e_7ff0;
const MODEL_REQUEST_RELEASE: usize = 0x52d_56f0;
/// A model index that names no model.
const NO_MODEL: u32 = 0x3f_ffff;
/// `[+0xabbe8c8]`: the pool the spawner checks: it spawns only while +0xc
/// minus +0x10 (u32 each) is more than 4.
const SPAWN_POOL: usize = 0xabb_e8c8;
/// A byte that, when set, stops cheats 7 and 10 (their wrappers' guard).
const SPAWN_BLOCKED: usize = 0x98f_78a9;
/// A vehicle's kind (a byte); cheats 7 and 10 do nothing while the
/// player's vehicle's is 12-14.
const VEHICLE_KIND: usize = 0xfa;

/// One of the game's cheat vehicles: its cheat number, its wrapper in the
/// cheat table (compared at load: it holds the hash), the model hash, and
/// whether the wrapper guards it ([`SPAWN_BLOCKED`], [`VEHICLE_KIND`]).
struct CheatVehicle {
    number: u8,
    wrapper: usize,
    hash: u64,
    guarded: bool,
}

/// The cheat vehicles, in the order of `feed::CHEAT_VEHICLES` (cheat 12,
/// `+0x30133e0`, spawns 7's model and is left out).
const VEHICLES: [CheatVehicle; 8] = [
    CheatVehicle { number: 7, wrapper: 0x301_1ce0, hash: 0x1d27_91ce_e56c_976b, guarded: true },
    CheatVehicle { number: 8, wrapper: 0x301_3300, hash: 0x3b9b_283a_5603_d341, guarded: false },
    CheatVehicle { number: 9, wrapper: 0x301_3330, hash: 0x4e86_41a5_68ee_2d15, guarded: false },
    CheatVehicle { number: 10, wrapper: 0x301_3360, hash: 0x71c4_65a1_4056_5342, guarded: true },
    CheatVehicle { number: 11, wrapper: 0x301_33b0, hash: 0xc39f_87f8_ecbd_a3fb, guarded: false },
    CheatVehicle { number: 13, wrapper: 0x301_3410, hash: 0x76e8_a9ba_e0c0_7d92, guarded: false },
    CheatVehicle { number: 14, wrapper: 0x301_3440, hash: 0x53b4_cee6_bf57_a0ac, guarded: false },
    CheatVehicle { number: 15, wrapper: 0x301_3470, hash: 0x10d3_23d5_55ac_74db, guarded: false },
];

/// `+0x2ede700()`: the player's inventory (`+0x4dd470(player id)`), or
/// null. Its vtable slot 1 gives its id (what `+0x3d5e030` passes on).
const PLAYER_INVENTORY: usize = 0x2ed_e700;
/// `+0x2ee6510(inventory id, area)`: how much cash (item [`CASH_ITEM`],
/// set at `+0x2ee6540`) the inventory holds in an area (`+0xb1ef00`).
const CASH_IN: usize = 0x2ee_6510;
/// The cash item (also what prices are paid in, `+0x2ee6090`).
const CASH_ITEM: u32 = 0x7c40_7083;
/// The areas the game's own payments read cash from (`+0x3d5e030`: the
/// first, then the second).
const CASH_AREAS: [u32; 2] = [0x96f2_de61, 0x545a_a73a];
/// `+0x1bdfa40(inventory, &transaction id, &request, &flags)`: hands a
/// reward-package request to the inventory as a transaction (`+0x1bdfab0`,
/// then `+0xdaac10`); how `+0x332fdd0` gives the player a package.
const GRANT_REWARD: usize = 0x1bd_fa40;
/// The reward request's vtable; its transaction (`+0x1ce8d10`) checks the
/// package and adds its outputs to the inventory.
const REWARD_REQUEST: usize = 0x670_ed20;
/// The request's reason, as `+0x332fdd0` passes it.
const REWARD_REASON: u32 = 0x43b7_248b;
/// `[+0xabb81f8]`: the reward packages: +0x18 the entries (0x70 bytes,
/// sorted by id at +0, the package at +8), +0x20 their count (u16), as
/// `+0x312600` reads them.
const REWARD_PACKAGES: usize = 0xabb_81f8;
/// `[+0xab3cd80]`: the transaction id a refused transaction gets.
const NO_TRANSACTION: usize = 0xab3_cd80;
/// What one click of Add cash aims at, and at most how many packages it
/// gives for it.
const CASH_TARGET: i64 = 100_000;
const CASH_MAX_GRANTS: i64 = 20;
/// God mode refills the health at most this often.
const GOD_EVERY: Duration = Duration::from_millis(250);
/// The closure capture of a god mode refill (no cheat's code).
const GOD_TICK: u32 = 0xffff_fffe;

/// Code of the game's, compared at load: what, where, the bytes (hex).
struct Check {
    what: &'static str,
    at: usize,
    hex: &'static str,
}

const CHECKS: [Check; 58] = [
    // Its first instructions, with the TLS index and the per-thread queues
    // (TLS slot 0 + 0x1400).
    Check {
        what: "task queue",
        at: RUN_IN_PHASE,
        hex: "41565657534883ec484889d78b059a2fb20665488b14255800000089ce488b04c280b808000000007505e8e55d2f0565488b042558000000488b08488b810014",
    },
    Check { what: "closure copy", at: COPY_U32, hex: "4885c974048b028901c3" },
    Check { what: "empty function", at: NOTHING, hex: "c3" },
    // The cheats' "cheat used" mark, which loads the player's ped global.
    Check {
        what: "player ped",
        at: 0x301_19a0,
        hex: "4883ec28488b058d54b4074885c074264883782000741f8b05cf1d93073b05150fef047411e8060b32008b05bc1d93078905020fef044883c428c3",
    },
    // The heal cheat's start: the player's ped, its id, the guard.
    Check {
        what: "heal cheat",
        at: 0x301_19e0,
        hex: "5657534883ec20488b354a54b4074885f6740f8b8e9c000000e832e0e20184c074084883c4205b5f5ec3",
    },
    Check { what: "heal guard", at: HEAL_GUARD, hex: "564883ec20e84681f7ff4885c0750e4885c00f95c020c84883c4205ec3488b48204889c6e80700000089c14889f0ebdf" },
    Check { what: "health refill", at: REFILL_HEALTH, hex: "4883ec2831d2e8255aedfe4885c0740c4889c14883c428e9046bcefe904883c428c3" },
    Check {
        what: "health component",
        at: HEALTH_OF,
        hex: "56534883ec284889ce8b899c00000089d380f301e867ff5e034885c00f95c108d974184885c0740f488b4020488b40684883c4285b5ec331c0ebf5488b0d2ed70f094889f2e8f6840000ebd7",
    },
    // The refill's start: it reads the component's +0x38 and +0x40.
    Check { what: "health values", at: 0x186_a7b0, hex: "41565657534883ec48c5f8297c2430c5f829742420c5fa107138c5fa1079404889cee8a91c07ff48" },
    Check { what: "set wanted level", at: SET_WANTED, hex: "4157415641554154565755534881ecd80100004889ce85d20f84f90000004885f60f84700200008b9e9c000000408aac" },
    // With the read of the level at +0x5f2c.
    Check {
        what: "raise wanted level",
        at: WANTED_UP,
        hex: "4157415641554154565755534883ec584885c90f84540100004889cf8b899c000000e85918c0024885c00f843d0100008b982c5f00004889f931d2e83040f8fd",
    },
    Check { what: "lower wanted level", at: WANTED_DOWN, hex: "4157415641554154565755534883ec584885c90f843e0100004889cf8b899c000000e8a90ec0024885c00f8427010000" },
    Check {
        what: "wanted component",
        at: WANTED_OF,
        hex: "89c82500003e003d00000600753a81e1ffff01000faf0d3163c505488b053663c50583c14a0fb70448483dffff00007417488b0d3063c505480faf81a8040000480381a0040000c331c0c3",
    },
    // The heal cheat's vehicle part: the global, the repair, the parts loop.
    Check {
        what: "vehicle repair cheat",
        at: 0x301_1a91,
        hex: "488b3d3046b6074885ff74444889f9e81b97d0fe8b8f9c000000e8f05704024885c0742c8b88c40000004885c97421488bb8c800000048c1e102488d1c894889f9e8a9cad1004883c7144883c3ec75ee",
    },
    Check { what: "vehicle repair", at: REPAIR_VEHICLE, hex: "564883ec204889ce8b899c000000e86de432034885c074084889c1e8e0911d044889f14883c4205ee973a7e403" },
    Check {
        what: "vehicle parts",
        at: VEHICLE_PARTS,
        hex: "89c82500003e003d00000400753a81e1ffff01000faf0d296db605488b052e6db60583c1120fb70448483dffff00007417488b0d286db605480faf812801000048038120010000c331c0c3",
    },
    Check { what: "part repair", at: REPAIR_PART, hex: "c5fa1009e9f7c331fc" },
    // All of it: it writes the weather types it reads back.
    Check {
        what: "next weather",
        at: NEXT_WEATHER,
        hex: "565753c5fa1005ed407d08c5fa100d294ec50331c04c8d1dc43d7d08c5f82ec80f96c031d231ff418b848310030000ffc0f735a93d7d08448b151e417d088b353c3e7d084189d18d4eff4589d0428d040131d2f7f64863c2420fb69418a40000004139d175114963d8420fb6941ba40000004139d1746041ffc031d2ffc74489c0f7f64189d039f776c331c0c5f82ec80f97c031d231ff4129c24101f24489d0f7f64189d031c04963d8420fb6941ba40000004139d1741341ffc0ffc04139f0440f44c739f076df4963d84401c131d289c8f7f64863c24489057e407d08420fb68418a4000000890503407d08420fb6841ba40000008905f83f7d085b5f5ec3",
    },
    // All of it: the clock's time it compares (+0xab5cdd0), the day step,
    // the set through its thunk.
    Check {
        what: "advance clock",
        at: ADVANCE_CLOCK,
        hex: "4156565755534883ec304489c689d789cb4c8d7424204c89f189da4189f84189f1e8ba7dea01488d0dc393b407e87e7eea014c89f189c5e8747eea0139e87d11488d0d9993b407ba01000000e87f96190289d989fa4189f0e8e3feffff904883c4305b5d5f5e415ec3",
    },
    Check { what: "set clock thunk", at: 0x301_3920, hex: "e9fb61aafe" },
    Check {
        what: "set clock",
        at: 0x1ab_9b20,
        hex: "5657534883ec50c5fc100591320a094589c14189d089ca488d742430488d0d8d320a09488d3d76320a09c5fc1106c744242000000000c5f877e8c21b4003c605",
    },
    // The spawner up to its read of the player: the model lookup, the
    // per-frame notice, the pool it checks ([`SPAWN_POOL`] at +0x5f).
    Check {
        what: "vehicle spawner",
        at: SPAWN_VEHICLE,
        hex: "564881ece0070000c5f829b424d0070000488d74242c4531c04889f2c706ffff3f00e8b9da0afd8b06f7d0a9ffff3f000f8420020000e835fcffff8b0dbf14a803e85aeedb014885c074144889c131d2e85b8a9dfd810da114a803ffff0100488b0532cbba078b480c2b481083f9050f82e10100008b54242c488d7424284889f1e88a36b1004889f1e80237b10084c00f84b6010000488b056b50b407",
    },
    Check {
        what: "model lookup",
        at: MODEL_LOOKUP,
        hex: "565755534885c9744b448b15b46461074d85d2743f4989d14889c831d249f7f24c8d1599646107486bd258428b44120c4885c0741f4a8d54120848c1e0034c8b",
    },
    // Each cheat vehicle's wrapper, all of it: its guard (7 and 10), the
    // hash it passes, its number.
    Check {
        what: "cheat vehicle 7",
        at: 0x301_1ce0,
        hex: "4883ec28803dbe5b8e06007518488b05d443b6074885c074118a80fa00000004f43c0373054883c428c348b96b976ce5ce91271de817000000b907000000baffffffff4883c428e934feffff",
    },
    Check { what: "cheat vehicle 8", at: 0x301_3300, hex: "4883ec2848b941d303563a289b3be81deaffffb908000000baffffffff4883c428e93ae8ffff" },
    Check { what: "cheat vehicle 9", at: 0x301_3330, hex: "4883ec2848b9152dee68a541864ee8ede9ffffb909000000baffffffff4883c428e90ae8ffff" },
    Check {
        what: "cheat vehicle 10",
        at: 0x301_3360,
        hex: "4883ec28803d3e458e06007518488b05542db6074885c074118a80fa00000004f43c0373054883c428c348b942535640a165c471e897e9ffffb90a000000baffffffff4883c428e9b4e7ffff",
    },
    Check { what: "cheat vehicle 11", at: 0x301_33b0, hex: "4883ec2848b9fba3bdecf8879fc3e86de9ffffb90b000000baffffffff4883c428e98ae7ffff" },
    Check { what: "cheat vehicle 13", at: 0x301_3410, hex: "4883ec2848b9927dc0e0baa9e876e80de9ffffb90d000000baffffffff4883c428e92ae7ffff" },
    Check { what: "cheat vehicle 14", at: 0x301_3440, hex: "4883ec2848b9aca057bfe6ceb453e8dde8ffffb90e000000baffffffff4883c428e9fae6ffff" },
    Check { what: "cheat vehicle 15", at: 0x301_3470, hex: "4883ec2848b9db74ac55d523d310e8ade8ffffb90f000000baffffffff4883c428e9cae6ffff" },
    // All of it: the player's ped, its id, the inventory lookup.
    Check { what: "player inventory", at: PLAYER_INVENTORY, hex: "488b053187c7074885c0740b8b889c000000e959ed5ffd31c0c3" },
    Check { what: "cash count", at: CASH_IN, hex: "564883ec2089d689ca488b0db8c6a307e8aba6fdff4889c189f24883c4205ee90c000000" },
    // Where the count jumps to: the cash item, then the item count.
    Check { what: "cash item", at: 0x2ee_6540, hex: "4189d0ba8370407ce9b389c3fd" },
    // All of it: the flags it adds (2), the refused id it gives.
    Check {
        what: "reward grant",
        at: GRANT_REWARD,
        hex: "41565657534883ec284d89ce4c89c74889d64889cbe886643f0384c074154889d9e8fa9754fe4883380074254883780800741e458a0e4889d94889f24989f84180c9024883c4285b5f5e415ee91f0000008b05e9d2f50889064883c4285b5f5e415ec3",
    },
    // Its start: the request copied, the reward request's vtable.
    Check {
        what: "reward transaction",
        at: 0x1bd_fab0,
        hex: "41574156415541545657534881ec80000000c5f82974247044884c242f4889cfc5c857f64889d6498b4008498b480d488944243848894c243d488d0d30f2b204",
    },
    // All of it: the packages' entries (+0x18, 0x70 bytes), count (+0x20).
    Check {
        what: "reward lookup",
        at: 0x31_2600,
        hex: "4885c9744c440fb741204d85c07442488b49184d89c24d89c14889c849d1e94d6bd97042391418730b49f7d14a8d4418704d01d14d89ca4d85c97fe04d6bc0704c01c14839c87409391075054883c008c331c0c3",
    },
    // How the game builds the request (inside `+0x332fdd0`): the table,
    // the vtable, the reason, the package at +0x18, the rest zero.
    Check {
        what: "reward request",
        at: 0x332_fe45,
        hex: "488b0dac8388074889c389ea488d05c8ee3d03c5f857c048c744243000000000c74424388b24b743c644243c004889442428896c2440c5fc11442444c744246400000000c5f877e86f27fefc4885c0",
    },
    // The package transaction's start: the package from the request +0x18,
    // looked up in the table.
    Check {
        what: "reward package",
        at: 0x1ce_8d10,
        hex: "4157415641554154565755534881ec98010000c5f829b42480010000488d05eddbec084889cf4d89ce4c89c689d548898424880000008b591889d9e870641e018b1085d274244889f1c5f828b424800100004881c4980100005b5d5f5e415c415d415e415fe986ce1c01488b0d77f4ec0889dae8789862fe4885c00f84f80600",
    },
    // The ped spawn chain: the first 48 bytes of each function, read from the running game.
    Check { what: "ped spawn", at: SPAWN_PED, hex: "415741564154565755534883ec604c89ce4d89c64889d389cde802ea0c048b90640200004c89f1e834f182ff84c00f84" },
    Check { what: "model ready", at: MODEL_READY, hex: "4883ec2889c8f7d0a9ffff3f007415e8dcf889048a80840000002408c0e8034883c428c331c0ebf7cccccccccccccccc" },
    Check { what: "ped creation", at: 0x24a_5cf0, hex: "565755534883ec3889c8f7d0a9ffff3f000f84b601000089d54489cf4489c389cee8bacc9e024885c00f849e010000e8" },
    Check { what: "request init 54", at: REQUEST_INIT_54, hex: "564883ec204889ce48c70100000000c74108000003ffe8150000004889f04883c4205ec3cccccccccccccccccccccccc" },
    Check { what: "request init 84", at: REQUEST_INIT_84, hex: "4889c848c70100000000c7410800000000c3cccccccccccccccccccccccccccc488b0148ffa0f0000000cccccccccccc" },
    Check { what: "request init", at: REQUEST_INIT, hex: "41565657534883ec48c5f829742430c5fa100531777405c5fb101511a48d05c5f8280d39008d05c5c857f631db488d7c" },
    Check { what: "ped spawn full", at: PED_SPAWN_FULL, hex: "415741565657534883ec4089cf488b0dc44a50074c89c64889d349b800000000ffffffff488b41203dfeff01000f84ea" },
    Check { what: "ped finish", at: PED_FINISH, hex: "41574156565755534881ecf80000008bb99c0000004889ce4889d389f9e8bed4e0038a8058010000a80174092402d0e8" },
    // The game's own "put a ped here" (what its player creation calls), the first 48 bytes.
    Check { what: "put ped", at: PUT_PED, hex: "4157415641554154565755534883ec58408aac24c00000004889ce4489cb4889d789e83401f681ee000000400f94c108" },
    // The four preparation calls of the game's player creation (+0x26738d0), before its spawn.
    Check { what: "variation desc", at: VARIATION_DESC, hex: "565755534883ec284889cec74108000003ff48c70100000000c641080489d14489c389d5e827c933ff4885c0744b81b8" },
    Check { what: "variation lookup", at: VARIATION_LOOKUP, hex: "564883ec2089d6e8a4c833ff4885c0741e8a889900000080e10780f9067510488b486089f24883c4205ee9919b21fc31" },
    Check { what: "variation key", at: VARIATION_KEY, hex: "564883ec2048b800000000000003ff4489014889ce4889410489d0f7d0a9ffff3f000f94c04585c00f94c108c180f901" },
    Check { what: "variation release", at: VARIATION_RELEASE, hex: "564883ec204889cee8134f53ff4889f14883c4205ee9064f53ffcccccccccccc564883ec3031c9b205e8c29122ff488d" },
    Check { what: "model loaded", at: MODEL_LOADED, hex: "4157415641554154565755534883ec2889cd81e5ffff3f0081fdffff3f000f842f010000488b3d5d615e02e8c09e0dfb" },
    Check { what: "variation ready", at: VARIATION_READY, hex: "41565657534883ec3889c8f7d0a9ffff3f00743d4489c64889d789cbe88fb4be0484c0742c4c8d74242c89da4989f841" },
    Check { what: "variation request", at: VARIATION_REQUEST, hex: "4156565755534883ec708954244866c70100008951044889ce498b0048894108418b400889411031c088411444884915" },
    // The model request the cheat spawner makes and drops at once (so the model never loads
    // there); the multiplayer car sync holds one until it is loaded (read from the running
    // game with the code probe, 2026-12-03).
    Check {
        what: "model request",
        at: MODEL_REQUEST,
        hex: "564883ec60895424484889cef7d266c7010000f7c2ffff3f00744d488d442450c5f857c04c8d4c244c4c8d057c62fc06",
    },
    Check {
        what: "model request ready",
        at: MODEL_REQUEST_READY,
        hex: "564883ec204889cee8e300120084c0740d4889f14883c4205ee99201000031c04883c4205ec3",
    },
    Check {
        what: "model request release",
        at: MODEL_REQUEST_RELEASE,
        hex: "564883ec200fb701a9ff3f000075064883c4205ec34889cee8c3a320fb66c7060000ebeb",
    },
];

/// The checks every cheat needs (the queue and the player).
const ALWAYS: [&str; 4] = ["task queue", "closure copy", "empty function", "player ped"];

/// The checks of each cheat besides [`ALWAYS`].
fn needs(cheat: Cheat) -> &'static [&'static str] {
    match cheat {
        Cheat::Heal => &["heal cheat", "heal guard", "health refill", "health component", "health values"],
        Cheat::ClearWanted => &["set wanted level", "wanted component", "raise wanted level"],
        Cheat::WantedUp => &["raise wanted level", "wanted component"],
        Cheat::WantedDown => &["lower wanted level", "wanted component", "raise wanted level"],
        Cheat::RepairVehicle => &["vehicle repair cheat", "vehicle repair", "vehicle parts", "part repair"],
        Cheat::NextWeather => &["next weather"],
        Cheat::SetHour(_) => &["advance clock", "set clock thunk", "set clock"],
        Cheat::SpawnVehicle(_) => &[
            "vehicle spawner",
            "model lookup",
            "cheat vehicle 7",
            "cheat vehicle 8",
            "cheat vehicle 9",
            "cheat vehicle 10",
            "cheat vehicle 11",
            "cheat vehicle 13",
            "cheat vehicle 14",
            "cheat vehicle 15",
        ],
        Cheat::AddCash => &[
            "player inventory",
            "cash count",
            "cash item",
            "reward grant",
            "reward transaction",
            "reward lookup",
            "reward request",
            "reward package",
        ],
        Cheat::GodMode(_) => &["heal cheat", "heal guard", "health refill", "health component", "health values"],
        Cheat::PullPed => &["put ped"],
        Cheat::SpawnTestPed => &[
            "variation desc",
            "variation lookup",
            "variation key",
            "variation request",
            "variation ready",
            "model loaded",
            "variation release",
            "ped spawn",
            "ped spawn full",
            "ped finish",
            "model ready",
            "ped creation",
            "request init 54",
            "request init 84",
            "request init",
            "model lookup",
        ],
    }
}

/// `hex` as bytes.
fn bytes(hex: &str) -> Vec<u8> {
    (0..hex.len() / 2).filter_map(|i| u8::from_str_radix(hex.get(2 * i..2 * i + 2)?, 16).ok()).collect()
}

/// `n` bytes of our own process at `at`, if they can be read.
fn read(at: usize, n: usize) -> Option<Vec<u8>> {
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut out = vec![0u8; n];
    let mut done = 0usize;
    // SAFETY: the kernel copies at most `n` bytes into `out`, and fails
    // where there is nothing to read.
    let ok = unsafe { ReadProcessMemory(GetCurrentProcess(), at as *const _, out.as_mut_ptr().cast(), n, &mut done) };
    (ok != 0 && done == n).then_some(out)
}

/// Whether the game's code at `at` is `expected` as the loader left it:
/// its TLS-array loads (`mov r64, gs:[0x58]`) are calls to the loader's
/// thunks in memory (`victory_loader::tls`). `Err`: the first offset that
/// differs (or `None`: not readable).
fn same_code(at: usize, expected: &[u8]) -> Result<(), Option<usize>> {
    let live = read(at, expected.len()).ok_or(None)?;
    if victory_loader::same_code(&live, expected) {
        return Ok(());
    }
    Err(live.iter().zip(expected).position(|(a, b)| a != b))
}

/// Whether each cheat can be made in the image at `base` (`Err`: which of
/// the game's functions differ).
fn verify(base: usize) -> Vec<(Cheat, Result<(), String>)> {
    verify_with(base, spawn_test_on())
}

/// The checks whose code differed at the start (set once by [`verify_with`]).
static DIFFERED: OnceLock<Vec<&'static str>> = OnceLock::new();

/// [`verify`], with the experimental ped spawn switched on or off as given.
fn verify_with(base: usize, spawn_test: bool) -> Vec<(Cheat, Result<(), String>)> {
    let mut differ: Vec<&str> = Vec::new();
    for c in &CHECKS {
        // The task-queue function's first instructions are our jump when
        // the loader hooked it (`victory_loader::queue_hook`, compared
        // there): the rest is compared here.
        let skip = if c.at == RUN_IN_PHASE && victory_loader::queue_hook::hooked() == Some(Ok(())) {
            victory_loader::queue_hook::PROLOGUE.len()
        } else if c.at == SPAWN_PED && victory_loader::spawn_hook::hooked() == Some(Ok(())) {
            // Our own jump to the call-in (the ped spawn's hook), the rest compared.
            victory_loader::spawn_hook::JUMP_LEN
        } else {
            0
        };
        if let Err(at) = same_code(base + c.at + skip, &bytes(c.hex)[skip..]).map_err(|at| at.map(|o| o + skip)) {
            let first = at.map_or("not readable".to_owned(), |o| format!("first difference at +{o:#x}"));
            tracing::info!(what = c.what, at = format_args!("{:#x}", c.at), first = %first, "title cheats: the game's code differs from the expected");
            differ.push(c.what);
        }
    }
    let _ = DIFFERED.set(differ.clone());
    Cheat::ALL
        .iter()
        .map(|&cheat| {
            let bad: Vec<&str> = ALWAYS.iter().chain(needs(cheat)).copied().filter(|n| differ.contains(n)).collect();
            let allowed = if bad.is_empty() && matches!(cheat, Cheat::SpawnTestPed | Cheat::PullPed) && !spawn_test {
                Err("Off: the multiplayer mod's experimental ped spawn needs VICTORY_MP_SPAWNTEST=1 (back up your save first).".to_owned())
            } else if bad.is_empty() {
                Ok(())
            } else {
                Err(format!("Not offered: the game's code is not the one expected ({}; another build of the game?).", bad.join(", ")))
            };
            (cheat, allowed)
        })
        .collect()
}

/// Whether the game's code that loads the player's ped global is the one
/// expected (the `player ped` check of [`CHECKS`]): what the multiplayer mod
/// asks before it reads the ped from `[+0xab56e38]`.
pub(crate) fn player_ped_code_ok(base: usize) -> bool {
    CHECKS.iter().find(|c| c.what == "player ped").is_some_and(|c| same_code(base + c.at, &bytes(c.hex)).is_ok())
}

/// Whether the experimental ped spawn is switched on (`VICTORY_MP_SPAWNTEST=1`).
fn spawn_test_on() -> bool {
    std::env::var("VICTORY_MP_SPAWNTEST").is_ok_and(|v| v.trim() == "1")
}

/// The image the cheats act on (set at start; a test's fake one).
static BASE: AtomicUsize = AtomicUsize::new(0);
/// What [`verify`] found, once the image is there.
static ALLOWED: OnceLock<Vec<(Cheat, Result<(), String>)>> = OnceLock::new();

/// Starts the check of the image at `base` (a second after the start: the
/// image is mapped by then).
pub(crate) fn start(base: usize) {
    // (This build: nothing at all unless the multiplayer addons are on.)
    if base == 0 || !victory_loader::mp_patch::mp_on() {
        return;
    }
    BASE.store(base, Relaxed);
    feed::set_cheat_thread_point(thread_point);
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        let _ = std::thread::Builder::new().name("victory-title-cheats".into()).spawn(move || {
            std::thread::sleep(Duration::from_secs(1));
            let allowed = verify(base);
            let bad: Vec<String> = allowed.iter().filter_map(|(c, a)| a.as_ref().err().map(|why| format!("{}: {why}", c.label()))).collect();
            if bad.is_empty() {
                tracing::info!("title cheats: the game's functions are the ones expected (the Cheats tab, VICTORY_CHEATS, can offer them all)");
            } else {
                tracing::info!(not_offered = %bad.join(" | "), "title cheats: some are not offered");
            }
            feed::publish_cheats(allowed.clone());
            let _ = ALLOWED.set(allowed);
        });
    });
}

/// Whether this thread has the game's task queues, so that queue 4 takes
/// the closure for the game's update instead of running it now.
fn thread_has_queues() -> bool {
    let tls: usize;
    // SAFETY: reads the TEB's TLS array pointer (gs:[0x58] on x64 Windows).
    unsafe { std::arch::asm!("mov {}, qword ptr gs:[0x58]", out(reg) tls, options(nostack, readonly, preserves_flags)) };
    // The phase the game falls back to when the thread has no queue of
    // its own for the phase (`+0xab56e40[phase]`, -1: none).
    let base = BASE.load(Relaxed);
    let fallback = peek(base + PHASE_FALLBACK + PHASE as usize * 4, 4).map(|v| v as u32 as i32);
    block_has_queues(tls, victory_loader::image_tls_index(), fallback)
}

/// [`thread_has_queues`] for the TLS array `tls`, the title's block being
/// `tls[index]`: the queue function (`+0x2e5b80`) reads the block through
/// the loader's thunk (`&tls[index]`, `victory_loader::tls`; the image's
/// `_tls_index` reads 0 then), asks that it is initialised (+8), and takes
/// the queue table at +0x1400 and its entry for the phase.
fn block_has_queues(tls: usize, index: u32, fallback: Option<i32>) -> bool {
    let ready = || -> Option<bool> {
        let block = peek(tls + index as usize * 8, 8)? as usize;
        let initialised = peek(block + 8, 1)? != 0;
        let queues = peek(block + 0x1400, 8)? as usize;
        let mut queue = peek(queues + PHASE as usize * 8, 8)?;
        // No queue of its own for the phase: the one the game falls back
        // to, as its queue function does.
        if queue == 0
            && let Some(other) = fallback.filter(|&f| (0..32).contains(&f))
        {
            queue = peek(queues + other as usize * 8, 8)?;
        }
        Some(initialised && queues != 0 && queue != 0)
    };
    tls != 0 && ready().unwrap_or(false)
}

/// The title called into ours with a cheat waiting (its frame wait, its
/// input reading): on a thread of the game's with its task queues, each
/// waiting cheat goes to queue 4.
fn thread_point() {
    point(false);
}

/// The game's settings update called into ours (`title_settings`'s hook,
/// `victory_loader::settings_hook`): the game's per-frame system updates
/// run it (+0xcab240 from +0xcab0f0), on the game's update thread. With a
/// cheat waiting it goes to queue 4 if this thread has the queues, and is
/// otherwise made right here, between the game's system updates, where the
/// game's own update would run it a moment later.
///
/// Why this exists: the Cheats tab's clicks waited for good ("Asked;
/// waiting for one of the game's threads", 2026-11-28). The only call-ins
/// were the title's frame wait and input reading, and none of their threads
/// had the queues; the settings update is the one call-in known to be on
/// the game's update. `VICTORY_CHEATS_ON_UPDATE=0`: only the queue, as
/// before.
pub(crate) fn update_point() {
    static ON: OnceLock<bool> = OnceLock::new();
    if *ON.get_or_init(|| std::env::var_os("VICTORY_CHEATS_ON_UPDATE").is_none_or(|v| v != "0"))
        && (feed::cheats_pending() || GOD.load(Relaxed) || PULL_PED.load(Relaxed) != 0 || PUPPET_COUNT.load(Relaxed) != 0 || WORLD_ON.load(Relaxed) || CARS_ON.load(Relaxed) || !feed::cheats_enabled())
    {
        point(true);
    }
}

/// The game's task-queue function called into ours
/// (`victory_loader::queue_hook`): its callers are the threads with the
/// game's queues, so a waiting cheat is handed to queue 4 here. Only an
/// atomic load unless a cheat waits (the game calls it very often); our own
/// hand-over calls the same function, which comes back here and is let
/// through.
pub(crate) fn queue_point(_phase: i32, _closure: usize) {
    if !feed::cheat_wants_thread() {
        return;
    }
    thread_local! {
        static INSIDE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    if INSIDE.with(|i| i.replace(true)) {
        return;
    }
    // (A panic must not unwind into the game's code.)
    let _ = std::panic::catch_unwind(|| point(false));
    INSIDE.with(|i| i.set(false));
}

/// Says once per thread (the first 8) what the queue check found there, so
/// a log tells which of the game's threads have the queues.
fn say_queues(on_update: bool, has: bool) {
    static SEEN: std::sync::Mutex<Vec<u32>> = std::sync::Mutex::new(Vec::new());
    let thread = crate::mp_hooks::thread_id();
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if seen.len() >= 8 || seen.contains(&thread) {
        return;
    }
    seen.push(thread);
    tracing::info!(thread, on_update, has_queues = has, "title cheats: a thread of the game's called in with a cheat waiting");
}

/// [`thread_point`] and [`update_point`]: `on_update` is the game's update
/// thread, where a cheat may be made at once.
fn point(on_update: bool) {
    if !feed::cheats_enabled() {
        feed::drop_cheat_requests("Not made: the Cheats tab was turned off.");
        if PULL_PED.swap(0, Relaxed) != 0 {
            set_ticking(GOD.load(Relaxed));
            tracing::info!("title cheats: the pulled pedestrian is let go (the Cheats tab was turned off)");
        }
        if GOD.swap(false, Relaxed) {
            god_mode_set(false);
            tracing::info!("title cheats: god mode off (the Cheats tab was turned off)");
            feed::cheat_outcome(Cheat::GodMode(false), Outcome::Applied, "Off: the Cheats tab was turned off.".to_owned());
        }
        return;
    }
    let base = BASE.load(Relaxed);
    let Some(allowed) = ALLOWED.get() else { return };
    if base == 0 {
        return;
    }
    // God mode alone: nothing to do until its next refill is due (checked
    // before the TLS reads, the title calls in often).
    let god_due = GOD.load(Relaxed) && god_due();
    let pull_due = (PULL_PED.load(Relaxed) != 0 || PUPPET_COUNT.load(Relaxed) != 0)
        && millis_since_start().saturating_sub(PULL_LAST.load(Relaxed)) >= PULL_EVERY_MS;
    let world_due = WORLD_ON.load(Relaxed) && millis_since_start().saturating_sub(WORLD_LAST.load(Relaxed)) >= WORLD_EVERY_MS;
    let car_due = CARS_ON.load(Relaxed) && millis_since_start().saturating_sub(CAR_LAST.load(Relaxed)) >= CAR_EVERY_MS;
    if !feed::cheats_pending() && !god_due && !pull_due && !world_due && !car_due {
        return;
    }
    let has_queues = thread_has_queues();
    say_queues(on_update, has_queues);
    if !has_queues && !on_update {
        static SAID: AtomicBool = AtomicBool::new(false);
        if feed::cheat_request_age().is_some_and(|age| age > Duration::from_secs(5)) && !SAID.swap(true, Relaxed) {
            tracing::info!("title cheats: a cheat waits; the game's calls into ours so far came from threads without its task queues");
        }
        return;
    }
    // Queued where the thread has the queues; made at once on the update
    // thread otherwise.
    let hand = |code: u32| {
        if has_queues {
            hand_to_game(base, code);
        } else {
            run(&code);
        }
    };
    while let Some(cheat) = feed::take_cheat_request() {
        match allowed.iter().find(|a| a.0 == cheat.kind()).map(|a| &a.1) {
            Some(Ok(())) if has_queues => queue(base, cheat),
            Some(Ok(())) => {
                tracing::info!(
                    cheat = cheat.label(),
                    thread = crate::mp_hooks::thread_id(),
                    "title cheats: made at once on the game's update thread (it has no task queues)"
                );
                run(&cheat.code());
            }
            Some(Err(why)) => feed::cheat_outcome(cheat, Outcome::Refused, why.clone()),
            None => {}
        }
    }
    if god_due && GOD.load(Relaxed) {
        GOD_LAST.store(millis_since_start(), Relaxed);
        hand(GOD_TICK);
    }
    if pull_due && (PULL_PED.load(Relaxed) != 0 || PUPPET_COUNT.load(Relaxed) != 0) {
        PULL_LAST.store(millis_since_start(), Relaxed);
        hand(PULL_TICK);
    }
    if world_due {
        WORLD_LAST.store(millis_since_start(), Relaxed);
        hand(WORLD_TICK);
    }
    if car_due {
        CAR_LAST.store(millis_since_start(), Relaxed);
        hand(CAR_TICK);
    }
}

// ---- The multiplayer car sync: a remote driver's car, of the same model, kept where they are ----

static CARS_ON: AtomicBool = AtomicBool::new(false);
static CAR_LAST: AtomicU64 = AtomicU64::new(0);

/// A remote player driving: their car's model and where it is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct CarTarget {
    pub player: u8,
    pub hash: u64,
    pub pos: [f32; 3],
    pub heading: f32,
    pub pitch: f32,
    pub roll: f32,
}

#[derive(Clone, Debug)]
struct RemoteCar {
    target: CarTarget,
    /// The game's vehicle that stands for it (0: none yet), its id and class word.
    vehicle: usize,
    id: u32,
    class: u64,
    /// When the spawner was last asked for it, and how often.
    asked_ms: u64,
    asks: u32,
    /// Our model request (a handle the game writes; boxed so its address stays), 0: none,
    /// and since when it waits.
    request: usize,
    request_ms: u64,
    /// The spawner was asked (the game makes the vehicle some frames later, through a
    /// callback): since when, the model's info a new vehicle of it has at +0x20, and the
    /// vehicles that were there before.
    pending_ms: u64,
    info: usize,
    /// (slot, id): a slot the game reuses (it keeps one cheat vehicle) gets a new id.
    before: Vec<(usize, u32)>,
}

/// The held request's handle for the game (zeroed, at a fixed address).
fn new_request() -> usize {
    Box::into_raw(Box::new([0u64; 2])) as usize
}

fn drop_request(base: usize, request: usize) {
    if request == 0 {
        return;
    }
    type Release = unsafe extern "system" fn(usize);
    // SAFETY: the game's request release (compared at load) on a request of ours.
    unsafe { game::<Release>(base, MODEL_REQUEST_RELEASE)(request) };
    // SAFETY: made by `new_request`, released above, used no more.
    drop(unsafe { Box::from_raw(request as *mut [u64; 2]) });
}

fn model_checks_ok() -> bool {
    DIFFERED.get().is_some_and(|d| !["model request", "model request ready", "model request release"].iter().any(|w| d.contains(w)))
}

static CAR_TARGETS: std::sync::Mutex<Vec<CarTarget>> = std::sync::Mutex::new(Vec::new());
static CARS: std::sync::Mutex<Vec<RemoteCar>> = std::sync::Mutex::new(Vec::new());

/// The remote drivers to show a car for (the multiplayer thread, every read).
pub(crate) fn set_remote_cars(targets: Vec<CarTarget>) {
    if !puppets_allowed() {
        return;
    }
    let on = !targets.is_empty();
    *CAR_TARGETS.lock().unwrap_or_else(|e| e.into_inner()) = targets;
    if on && !CARS_ON.swap(true, Relaxed) {
        feed::set_cheat_ticking(true);
    }
}

/// Where a model's info holds its 64-bit hash (found once from the cheat vehicles' models).
static VEHICLE_HASH_AT: OnceLock<Option<usize>> = OnceLock::new();

/// A vehicle's model hash: its model info (`+0x20`, as a ped's) at the offset found.
pub(crate) fn vehicle_model_hash(vehicle: usize) -> Option<u64> {
    let at = (*VEHICLE_HASH_AT.get()?)?;
    let info = peek(vehicle + 0x20, 8)? as usize;
    peek(info + at, 8).filter(|h| *h != 0)
}

/// Finds [`VEHICLE_HASH_AT`]: the offset in each cheat vehicle's model info that holds its
/// hash (on the game's update: the lookup is the game's).
fn find_vehicle_hash_at(base: usize) -> Option<usize> {
    if !cheat_allowed(Cheat::SpawnVehicle(0)) {
        return None;
    }
    type Lookup = unsafe extern "system" fn(u64, *mut u32, u8) -> usize;
    let mut found: Vec<Option<usize>> = Vec::new();
    for v in VEHICLES {
        let mut index = NO_MODEL;
        // SAFETY: the model registry's lookup (compared at load), as the spawner calls it.
        let info = unsafe { game::<Lookup>(base, MODEL_LOOKUP)(v.hash, &mut index, 0) };
        if info == 0 {
            continue;
        }
        let bytes = read(info, 0x400).unwrap_or_default();
        let at = (0..bytes.len().saturating_sub(7)).step_by(8).find(|&o| bytes[o..o + 8] == v.hash.to_le_bytes());
        tracing::info!(cheat = v.number, hash = format_args!("{:#018x}", v.hash), info = format_args!("{info:#x}"), at = ?at.map(|a| format!("{a:#x}")), "multiplayer: where a vehicle model's info holds its hash");
        found.push(at);
    }
    let first = found.iter().flatten().next().copied();
    (first.is_some() && found.iter().flatten().all(|a| Some(*a) == first)).then_some(first).flatten()
}

/// The live vehicles of the spawner's pool (`[+0xabbe8c8]`, laid out as the ped pool): those
/// whose class word, model info and id are set.
fn live_vehicles(base: usize) -> Vec<(usize, u32, u64)> {
    let Some(pool) = peek(base + SPAWN_POOL, 8).map(|p| p as usize) else { return Vec::new() };
    let (Some(storage), Some(elem), Some(capacity)) = (peek(pool, 8), peek(pool + 8, 4), peek(pool + 0xc, 4)) else { return Vec::new() };
    let (storage, elem, capacity) = (storage as usize, elem as usize, capacity as usize);
    if storage == 0 || elem == 0 || elem > 0x10000 || capacity == 0 || capacity > 100_000 {
        return Vec::new();
    }
    (0..capacity)
        .filter_map(|i| {
            let v = storage + i * elem;
            let class = peek(v, 8).filter(|c| *c > 0x10000)?;
            peek(v + 0x20, 8).filter(|m| *m != 0)?;
            let id = peek(v + ENTITY_ID, 4).filter(|id| *id != 0)? as u32;
            Some((v, id, class))
        })
        .collect()
}

/// The rows of a body facing `heading` with its nose `pitch` up and rolled `roll` right.
fn rows_for(heading: f32, pitch: f32, roll: f32) -> [[f32; 3]; 3] {
    let (sh, ch) = heading.sin_cos();
    let (sp, cp) = pitch.sin_cos();
    let fwd = [cp * ch, cp * sh, sp];
    let right0 = [sh, -ch, 0.0];
    let up0 = [right0[1] * fwd[2] - right0[2] * fwd[1], right0[2] * fwd[0] - right0[0] * fwd[2], right0[0] * fwd[1] - right0[1] * fwd[0]];
    let (sr, cr) = roll.sin_cos();
    let right = [0, 1, 2].map(|i| right0[i] * cr - up0[i] * sr);
    let up = [0, 1, 2].map(|i| up0[i] * cr + right0[i] * sr);
    [right, fwd, up]
}

/// On the game's update: each remote driver's car made (the game's own cheat spawner, with
/// their model) and put where they are, turned as their car is.
fn car_tick(base: usize) {
    let player = peek(base + PLAYER_PED, 8).unwrap_or(0) as usize;
    if player == 0 || !cheat_allowed(Cheat::SpawnVehicle(0)) || !cheat_allowed(Cheat::PullPed) {
        return;
    }
    let targets = CAR_TARGETS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let mut cars = CARS.lock().unwrap_or_else(|e| e.into_inner());
    cars.retain(|c| {
        let keep = targets.iter().any(|t| t.player == c.target.player && t.hash == c.target.hash);
        if !keep {
            drop_request(base, c.request);
        }
        keep
    });
    for t in &targets {
        match cars.iter_mut().find(|c| c.target.player == t.player) {
            Some(c) => c.target = *t,
            None => cars.push(RemoteCar {
                target: *t,
                vehicle: 0,
                id: 0,
                class: 0,
                asked_ms: 0,
                asks: 0,
                request: 0,
                request_ms: 0,
                pending_ms: 0,
                info: 0,
                before: Vec::new(),
            }),
        }
    }
    if cars.is_empty() {
        if targets.is_empty() {
            CARS_ON.store(false, Relaxed);
            set_ticking(PUPPET_COUNT.load(Relaxed) != 0 || GOD.load(Relaxed) || PULL_PED.load(Relaxed) != 0);
        }
        return;
    }
    let now = millis_since_start();
    let theirs: Vec<usize> = cars.iter().map(|c| c.vehicle).filter(|v| *v != 0).collect();
    for c in cars.iter_mut() {
        // Gone (the game removed it, or reused its slot): another one is made.
        if c.vehicle != 0 && (peek(c.vehicle, 8) != Some(c.class) || peek(c.vehicle + ENTITY_ID, 4) != Some(u64::from(c.id))) {
            tracing::info!(player = c.target.player, "multiplayer: a remote player's car went; another is made");
            c.vehicle = 0;
        }
        // Asked: the new vehicle of the model, when the game has made it (up to 5 s).
        if c.vehicle == 0 && c.pending_ms != 0 {
            let taken: Vec<usize> = theirs.clone();
            let made = live_vehicles(base)
                .into_iter()
                .find(|v| !c.before.contains(&(v.0, v.1)) && !taken.contains(&v.0) && peek(v.0 + 0x20, 8) == Some(c.info as u64));
            if let Some((v, id, class)) = made {
                (c.vehicle, c.id, c.class) = (v, id, class);
                c.pending_ms = 0;
                c.before.clear();
                drop_request(base, c.request);
                c.request = 0;
                tracing::info!(player = c.target.player, hash = format_args!("{:#018x}", c.target.hash), asks = c.asks, vehicle = format_args!("{v:#x}"), "multiplayer: a car was made for a remote driver");
            } else if now.saturating_sub(c.pending_ms) > 5000 {
                tracing::info!(player = c.target.player, asks = c.asks, "multiplayer: the game made no car in 5 s; asking again");
                c.pending_ms = 0;
                c.before.clear();
            }
            continue;
        }
        if c.vehicle == 0 {
            if c.asks >= 30 || peek(base + SPAWN_BLOCKED, 1).unwrap_or(0) != 0 || !model_checks_ok() {
                continue;
            }
            if spawn_pool_free(base).is_some_and(|free| free <= 4) {
                continue;
            }
            // The model first: our own request held until the game has loaded it (the
            // spawner asks and lets go at once, so by itself it never gets a model in).
            if c.request == 0 {
                type Lookup = unsafe extern "system" fn(u64, *mut u32, u8) -> usize;
                let mut index = NO_MODEL;
                // SAFETY: the model registry's lookup (compared at load), as the spawner calls it.
                c.info = unsafe { game::<Lookup>(base, MODEL_LOOKUP)(c.target.hash, &mut index, 0) };
                if index & NO_MODEL == NO_MODEL {
                    if c.asks == 0 {
                        tracing::info!(player = c.target.player, hash = format_args!("{:#018x}", c.target.hash), "multiplayer: a remote driver's car model is not one this game has; no car");
                    }
                    c.asks = 30;
                    continue;
                }
                c.request = new_request();
                c.request_ms = now;
                type Request = unsafe extern "system" fn(usize, u32);
                // SAFETY: the game's model request (compared at load) into a handle of ours.
                unsafe { game::<Request>(base, MODEL_REQUEST)(c.request, index & NO_MODEL) };
            }
            type Ready = unsafe extern "system" fn(usize) -> u8;
            // SAFETY: the game's "is it loaded" on our held request (compared at load).
            let ready = unsafe { game::<Ready>(base, MODEL_REQUEST_READY)(c.request) } & 1 != 0;
            if !ready {
                if now.saturating_sub(c.request_ms) > 20_000 {
                    tracing::info!(player = c.target.player, hash = format_args!("{:#018x}", c.target.hash), "multiplayer: a remote driver's car model did not load in 20 s; asked again");
                    drop_request(base, c.request);
                    c.request = 0;
                    c.asks += 10;
                }
                continue;
            }
            if now.saturating_sub(c.asked_ms) < 500 {
                continue;
            }
            c.asked_ms = now;
            c.asks += 1;
            let before = live_vehicles(base);
            let free_before = spawn_pool_free(base);
            type Spawn = unsafe extern "system" fn(u64);
            // SAFETY: the game's cheat spawner (compared at load) with a model hash, as its cheats
            // call it, on the game's update with a player; the first calls ask for the model.
            unsafe { game::<Spawn>(base, SPAWN_VEHICLE)(c.target.hash) };
            c.pending_ms = now;
            c.before = before.iter().map(|b| (b.0, b.1)).collect();
            if c.asks <= 3 || c.asks % 10 == 0 {
                tracing::info!(
                    player = c.target.player,
                    hash = format_args!("{:#018x}", c.target.hash),
                    asks = c.asks,
                    free_before = ?free_before,
                    free_after = ?spawn_pool_free(base),
                    live_before = before.len(),
                    live_after = live_vehicles(base).len(),
                    pool = ?peek(base + SPAWN_POOL, 8).map(|p| format!("{p:#x}")),
                    "multiplayer: asked the game for a remote driver's car (its model may be loading)"
                );
            }
            continue;
        }
        let t = c.target;
        let position = [t.pos[0], t.pos[1], t.pos[2], 0.0f32];
        type Put = unsafe extern "system" fn(usize, *const [f32; 4], u8, u8, u8);
        // SAFETY: the game's placement (compared at load), as for the puppets, on a live vehicle
        // of the game's (checked above), on the game's update.
        unsafe { game::<Put>(base, PUT_PED)(c.vehicle, &position, 1, 1, 0) };
        for (row, v) in rows_for(t.heading, t.pitch, t.roll).iter().enumerate() {
            for (i, x) in v.iter().enumerate() {
                // SAFETY: the live vehicle's matrix rows (+0x40 right, +0x50 forward, +0x60 up).
                unsafe { ((c.vehicle + 0x40 + row * 0x10 + i * 4) as *mut f32).write_volatile(*x) };
            }
        }
    }
}

// ---- The multiplayer world sync: the clock, the weather and the wanted level ----

/// The session runs ([`world_sync`] was called): the world tick is due every [`WORLD_EVERY_MS`].
static WORLD_ON: AtomicBool = AtomicBool::new(false);
static WORLD_LAST: AtomicU64 = AtomicU64::new(0);
/// The local player's wanted level as the last world tick read it (-1: not read).
static LOCAL_WANTED: AtomicI32 = AtomicI32::new(-1);

/// What the session asks of this game.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct WorldWant {
    /// The session's clock (seconds into the day): this game's is moved to it when it is
    /// more than [`CLOCK_SLACK_S`] off.
    pub clock_s: Option<u32>,
    /// The session's weather (from, to): this game's is stepped to the same `to`.
    pub weather: Option<[u8; 2]>,
    /// A wanted level the local player is raised to when lower (0: none).
    pub wanted_at_least: u8,
}

static WORLD_WANT: std::sync::Mutex<WorldWant> = std::sync::Mutex::new(WorldWant { clock_s: None, weather: None, wanted_at_least: 0 });
/// Game seconds the clock may be off before it is moved (the game's minute is about two real seconds).
const CLOCK_SLACK_S: i64 = 240;

/// Hands the session's wishes to the game's update (the multiplayer thread, every read).
pub(crate) fn world_sync(want: WorldWant) {
    *WORLD_WANT.lock().unwrap_or_else(|e| e.into_inner()) = want;
    if !WORLD_ON.swap(true, Relaxed) {
        feed::set_cheat_ticking(true);
    }
}

/// The local player's wanted level, as the world tick last read it.
pub(crate) fn local_wanted() -> Option<u8> {
    u8::try_from(LOCAL_WANTED.load(Relaxed)).ok()
}

/// The game's clock (seconds into the day), read from its globals.
pub(crate) fn clock_now(base: usize) -> Option<u32> {
    let (h, m, s) = (peek(base + CLOCK_TIME, 4)? as u32, peek(base + CLOCK_TIME + 4, 4)? as u32, peek(base + CLOCK_TIME + 8, 4)? as u32);
    (h < 24 && m < 60 && s < 60).then_some(h * 3600 + m * 60 + s)
}

/// The game's weather forecast: the types "next weather" steps through (the byte list at
/// +0xa4 of [`WEATHER_TYPES`], its count the first dword; as that function reads them).
fn weather_cycle(base: usize) -> Option<Vec<u8>> {
    let count = peek(base + WEATHER_TYPES, 4)? as usize;
    if count == 0 || count > 256 {
        return None;
    }
    read(base + WEATHER_TYPES + 0xa4, count)
}

/// The weather types blended from and to.
pub(crate) fn weather_now(base: usize) -> Option<[u8; 2]> {
    let (from, to) = (peek(base + WEATHER_FROM, 4)?, peek(base + WEATHER_TO, 4)?);
    (from < 255 && to < 255).then_some([from as u8, to as u8])
}

/// The cheats' "a tick is due" flag, kept on while the multiplayer world sync runs.
fn set_ticking(on: bool) {
    feed::set_cheat_ticking(on || WORLD_ON.load(Relaxed));
}

fn cheat_allowed(kind: Cheat) -> bool {
    ALLOWED.get().is_some_and(|a| a.iter().any(|(c, r)| *c == kind && r.is_ok()))
}

/// The world tick's memory: what was last asked, so each change is acted on (and said) once.
#[derive(Default)]
struct WorldDone {
    clock_at_ms: u64,
    weather_target: Option<u8>,
    weather_steps: u32,
    /// The session's weather was reached once: left to the game until it asks another.
    weather_reached: bool,
    wanted_at_ms: u64,
}

/// On the game's update: the local wanted level read; the clock, the weather and the
/// wanted level brought to what the session asks.
fn world_tick(base: usize) {
    static DONE: std::sync::Mutex<WorldDone> =
        std::sync::Mutex::new(WorldDone { clock_at_ms: 0, weather_target: None, weather_steps: 0, weather_reached: false, wanted_at_ms: 0 });
    let mut done = DONE.lock().unwrap_or_else(|e| e.into_inner());
    let want = *WORLD_WANT.lock().unwrap_or_else(|e| e.into_inner());
    let now_ms = millis_since_start();
    let ped = peek(base + PLAYER_PED, 8).unwrap_or(0) as usize;
    if ped != 0 && VEHICLE_HASH_AT.get().is_none() {
        let _ = VEHICLE_HASH_AT.set(find_vehicle_hash_at(base));
    }
    let wanted = if ped != 0 && cheat_allowed(Cheat::WantedUp) { wanted_level(base, ped) } else { None };
    let was = LOCAL_WANTED.swap(wanted.unwrap_or(-1), Relaxed);
    if was != wanted.unwrap_or(-1) {
        tracing::info!(was, now = ?wanted, "multiplayer: the local wanted level changed");
    }
    // The clock: moved when it is off by more than the slack, at most every 5 s.
    if let (Some(target), Some(now)) = (want.clock_s, clock_now(base))
        && cheat_allowed(Cheat::SetHour(0))
        && now_ms.saturating_sub(done.clock_at_ms) >= 5000
    {
        let off = (i64::from(target) - i64::from(now) + 86_400 + 43_200).rem_euclid(86_400) - 43_200;
        if off.abs() > CLOCK_SLACK_S {
            done.clock_at_ms = now_ms;
            type Advance = unsafe extern "system" fn(u32, u32, u32);
            // SAFETY: the game's own clock function (its bytes compared at load), as the
            // hour cheat calls it, on the game's update.
            unsafe { game::<Advance>(base, ADVANCE_CLOCK)(target / 3600, target / 60 % 60, target % 60) };
            tracing::info!(
                was = format_args!("{:02}:{:02}", now / 3600, now / 60 % 60),
                session = format_args!("{:02}:{:02}", target / 3600, target / 60 % 60),
                now = ?clock_now(base).map(|c| format!("{:02}:{:02}", c / 3600, c / 60 % 60)),
                "multiplayer: the clock was set to the session's"
            );
        }
    }
    // The weather: the game's own "next weather" stepped (once a tick) until it goes to
    // the session's; given up after 24 steps for a weather it never reaches.
    if let (Some([_, to]), Some([_, now_to]), Some(cycle)) = (want.weather, weather_now(base), weather_cycle(base))
        && cheat_allowed(Cheat::NextWeather)
    {
        if done.weather_target != Some(to) {
            done.weather_target = Some(to);
            done.weather_steps = 0;
            done.weather_reached = now_to == to;
            if !cycle.contains(&to) && now_to != to {
                tracing::info!(to, ?cycle, "multiplayer: the session's weather is not in this game's forecast; left as it is");
            }
        }
        // (Only toward a weather the forecast has: stepping goes round it, so at most its length.)
        let limit = cycle.len() as u32 + 1;
        // (Once reached it is left alone: the game moves its forecast on by itself, and
        // stepping again would fight it, the weather flickering.)
        if now_to != to && !done.weather_reached && cycle.contains(&to) && done.weather_steps < limit {
            done.weather_steps += 1;
            type Step = unsafe extern "system" fn();
            // SAFETY: the game's own weather step (compared at load), as its cheat calls it.
            unsafe { game::<Step>(base, NEXT_WEATHER)() };
            let after = weather_now(base);
            if after.is_some_and(|w| w[1] == to) {
                done.weather_reached = true;
                tracing::info!(to, steps = done.weather_steps, "multiplayer: the weather was set to the session's");
            } else if done.weather_steps == limit {
                tracing::info!(to, now = ?after, "multiplayer: the session's weather was not reached by stepping; left as it is");
            }
        }
    }
    // The wanted level: raised to a nearby player's (shared wanted), at most every 3 s.
    if let Some(level) = wanted
        && ped != 0
        && i32::from(want.wanted_at_least) > level
        && cheat_allowed(Cheat::ClearWanted)
        && now_ms.saturating_sub(done.wanted_at_ms) >= 3000
    {
        done.wanted_at_ms = now_ms;
        type SetWanted = unsafe extern "system" fn(usize, i32, u8, u8, u8);
        // SAFETY: the game's own set-wanted function (compared at load), as its clear
        // cheat calls it, with a level instead of 0.
        unsafe { game::<SetWanted>(base, SET_WANTED)(ped, i32::from(want.wanted_at_least), 1, 1, 1) };
        tracing::info!(was = level, asked = want.wanted_at_least, now = ?wanted_level(base, ped), "multiplayer: wanted level shared from a nearby player");
    }
}

/// Whether god mode is on (what the game's update refills for).
static GOD: AtomicBool = AtomicBool::new(false);
/// When god mode's last refill was handed to the game (ms since start).
static GOD_LAST: AtomicU64 = AtomicU64::new(0);
/// How many times god mode refilled the health, and when it last logged.
static GOD_REFILLS: AtomicU64 = AtomicU64::new(0);
static GOD_LOGGED: AtomicU64 = AtomicU64::new(0);

fn millis_since_start() -> u64 {
    static START: OnceLock<std::time::Instant> = OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64 + 1
}

/// Whether god mode's next refill is due.
fn god_due() -> bool {
    millis_since_start().saturating_sub(GOD_LAST.load(Relaxed)) >= GOD_EVERY.as_millis() as u64
}

/// God mode on or off, for the menu and the title's calls into ours.
fn god_mode_set(on: bool) {
    feed::set_god_mode(on);
    set_ticking(on || PULL_PED.load(Relaxed) != 0 || PUPPET_COUNT.load(Relaxed) != 0);
}

/// A closure as the game's task queue takes it: the capture, the function
/// called with it, the capture's copy/destroy, and one more (`ret`).
#[repr(C)]
struct Closure {
    data: *const u32,
    invoke: extern "system" fn(*const u32),
    manage: usize,
    finish: usize,
}

/// Hands `cheat` to the game's task queue 4, as its own cheat entry does.
fn queue(base: usize, cheat: Cheat) {
    tracing::info!(cheat = cheat.label(), thread = crate::mp_hooks::thread_id(), "title cheats: handed to the game's task queue");
    // Said before: inside the phase, the queue runs it at once.
    feed::cheat_outcome(cheat, Outcome::Waiting, "Handed to the game's update; waiting for it to run.".to_owned());
    hand_to_game(base, cheat.code());
}

/// Hands the capture `code` (a cheat's, or [`GOD_TICK`]) to the game's
/// task queue 4, for [`run`].
fn hand_to_game(base: usize, code: u32) {
    let closure = Closure { data: &code, invoke: run, manage: base + COPY_U32, finish: base + NOTHING };
    type RunInPhase = unsafe extern "system" fn(i32, *const Closure);
    // SAFETY: the game's queue function (its bytes compared at load), as its
    // cheat entry calls it, on one of its threads that has its queues; it
    // copies the closure and the capture (by the manager) before returning.
    unsafe {
        let run_in_phase = std::mem::transmute::<usize, RunInPhase>(base + RUN_IN_PHASE);
        run_in_phase(PHASE, &closure);
    }
}

/// The game's update runs a cheat handed to it ([`queue`]).
extern "system" fn run(code: *const u32) {
    // SAFETY: the capture the queue copied from ours.
    let code = unsafe { code.read() };
    let base = BASE.load(Relaxed);
    if code == PULL_TICK {
        // (A panic must not unwind into the game's code.)
        let _ = std::panic::catch_unwind(|| pull_tick(base));
        return;
    }
    if code == CAR_TICK {
        // (A panic must not unwind into the game's code.)
        let _ = std::panic::catch_unwind(|| car_tick(base));
        return;
    }
    if code == WORLD_TICK {
        // (A panic must not unwind into the game's code.)
        let _ = std::panic::catch_unwind(|| world_tick(base));
        return;
    }
    if code == GOD_TICK {
        // (A panic must not unwind into the game's code.)
        let _ = std::panic::catch_unwind(|| god_tick(base));
        return;
    }
    let Some(cheat) = Cheat::from_code(code) else { return };
    // (A panic must not unwind into the game's code.)
    let done = std::panic::catch_unwind(|| apply(base, cheat)).unwrap_or_else(|_| Err("a panic in our code".to_owned()));
    match done {
        Ok(text) => {
            tracing::info!(cheat = cheat.label(), what = %text, "title cheats: made by the game");
            feed::cheat_outcome(cheat, Outcome::Applied, text);
        }
        Err(why) => {
            tracing::info!(cheat = cheat.label(), why = %why, "title cheats: not made");
            feed::cheat_outcome(cheat, Outcome::Refused, why);
        }
    }
}

type Entity = unsafe extern "system" fn(usize);
type EntityToComponent = unsafe extern "system" fn(u32) -> usize;

/// The game's function at `base + at` as `T`.
///
/// # Safety
/// `at` must be one of the functions compared at load, with that signature.
unsafe fn game<T: Copy>(base: usize, at: usize) -> T {
    // SAFETY: by the caller; `T` is a function pointer type.
    unsafe { std::mem::transmute_copy::<usize, T>(&(base + at)) }
}

/// The player's wanted level, as the game's raise and lower read it.
fn wanted_level(base: usize, ped: usize) -> Option<i32> {
    let id = peek(ped + ENTITY_ID, 4)? as u32;
    // SAFETY: the game's component lookup (compared at load), on its update.
    let component = unsafe { game::<EntityToComponent>(base, WANTED_OF)(id) };
    (component != 0).then(|| peek(component + WANTED_LEVEL, 4).map(|v| v as i32)).flatten()
}

/// The player's health and its most, from the health component.
fn health(base: usize, ped: usize) -> Option<(f32, f32)> {
    type HealthOf = unsafe extern "system" fn(usize, u8) -> usize;
    // SAFETY: the game's getter (compared at load), on its update.
    let component = unsafe { game::<HealthOf>(base, HEALTH_OF)(ped, 0) };
    if component == 0 {
        return None;
    }
    let f = |at: usize| peek(component + at, 4).map(|v| f32::from_bits(v as u32));
    Some((f(0x40)?, f(0x38)?))
}

/// Makes `cheat` in the image at `base`, on the game's update; what the
/// game did, read back.
fn apply(base: usize, cheat: Cheat) -> Result<String, String> {
    let ped = peek(base + PLAYER_PED, 8).unwrap_or(0) as usize;
    if ped == 0 && !matches!(cheat, Cheat::NextWeather | Cheat::SetHour(_) | Cheat::GodMode(false)) {
        return Err("No player in the world yet (the game's player pointer is empty).".to_owned());
    }
    // SAFETY (each call below): the game's own function, its bytes compared
    // at load, with the arguments its own callers pass, on the game's
    // update (task queue 4, where its cheats run).
    match cheat {
        Cheat::Heal => {
            let id = peek(ped + ENTITY_ID, 4).ok_or("the player cannot be read")? as u32;
            type Guard = unsafe extern "system" fn(u32) -> u8;
            if unsafe { game::<Guard>(base, HEAL_GUARD)(id) } & 1 != 0 {
                return Err("The game does not heal the player now (its own heal cheat stops here too: dead, or a state it keeps).".to_owned());
            }
            let before = health(base, ped);
            unsafe { game::<Entity>(base, REFILL_HEALTH)(ped) };
            Ok(match (before, health(base, ped)) {
                (Some((was, _)), Some((now, most))) => format!("Health {was:.0} -> {now:.0} (most {most:.0})."),
                _ => "Refilled (the health could not be read back).".to_owned(),
            })
        }
        Cheat::ClearWanted => {
            let before = wanted_level(base, ped);
            type SetWanted = unsafe extern "system" fn(usize, i32, u8, u8, u8);
            unsafe { game::<SetWanted>(base, SET_WANTED)(ped, 0, 1, 1, 1) };
            match (before, wanted_level(base, ped)) {
                (Some(was), Some(0)) => Ok(format!("Wanted level {was} -> 0.")),
                (_, Some(now)) => Err(format!("The game kept wanted level {now} (it may clear it in a moment; look at the stars).")),
                _ => Ok("Cleared (the level could not be read back).".to_owned()),
            }
        }
        Cheat::WantedUp | Cheat::WantedDown => {
            let before = wanted_level(base, ped);
            let at = if cheat == Cheat::WantedUp { WANTED_UP } else { WANTED_DOWN };
            unsafe { game::<Entity>(base, at)(ped) };
            match (before, wanted_level(base, ped)) {
                (Some(was), Some(now)) if was != now => Ok(format!("Wanted level {was} -> {now}.")),
                (Some(was), Some(_)) => Err(format!("Wanted level stays {was} (the game's limit, or it changes over the next moments).")),
                _ => Ok("Done (the level could not be read back).".to_owned()),
            }
        }
        Cheat::RepairVehicle => {
            let vehicle = peek(base + PLAYER_VEHICLE, 8).unwrap_or(0) as usize;
            if vehicle == 0 {
                return Err("No vehicle: the game has no current vehicle for the player.".to_owned());
            }
            unsafe { game::<Entity>(base, REPAIR_VEHICLE)(vehicle) };
            let id = peek(vehicle + ENTITY_ID, 4).ok_or("the vehicle cannot be read")? as u32;
            let parts = unsafe { game::<EntityToComponent>(base, VEHICLE_PARTS)(id) };
            let count = if parts == 0 { 0 } else { peek(parts + 0xc4, 4).unwrap_or(0) as usize };
            let list = if count == 0 { 0 } else { peek(parts + 0xc8, 8).unwrap_or(0) as usize };
            if list != 0 {
                for i in 0..count {
                    unsafe { game::<Entity>(base, REPAIR_PART)(list + i * 0x14) };
                }
            }
            Ok(format!("Repaired by the game ({} parts).", if list != 0 { count } else { 0 }))
        }
        Cheat::NextWeather => {
            let types = || Some((peek(base + WEATHER_FROM, 4)?, peek(base + WEATHER_TO, 4)?));
            let before = types();
            type Step = unsafe extern "system" fn();
            unsafe { game::<Step>(base, NEXT_WEATHER)() };
            Ok(match (before, types()) {
                (Some(was), Some(now)) => format!("Weather types {}/{} -> {}/{} (blended from/to).", was.0, was.1, now.0, now.1),
                _ => "Changed (the weather could not be read back).".to_owned(),
            })
        }
        Cheat::SetHour(hour) => {
            let clock = || Some((peek(base + CLOCK_TIME, 4)? as u32, peek(base + CLOCK_TIME + 4, 4)? as u32));
            let before = clock();
            type Advance = unsafe extern "system" fn(u32, u32, u32);
            unsafe { game::<Advance>(base, ADVANCE_CLOCK)(u32::from(hour % 24), 0, 0) };
            match (before, clock()) {
                (Some(was), Some(now)) if now.0 == u32::from(hour % 24) => Ok(format!("Clock {:02}:{:02} -> {:02}:{:02}.", was.0, was.1, now.0, now.1)),
                (_, Some(now)) => Err(format!("The game kept the clock at {:02}:{:02}.", now.0, now.1)),
                _ => Ok("Set (the clock could not be read back).".to_owned()),
            }
        }
        Cheat::SpawnVehicle(i) => spawn_vehicle(base, i),
        Cheat::AddCash => add_cash(base),
        Cheat::SpawnTestPed => ask_test_spawn(),
        Cheat::PullPed => pull_ped(base, ped),
        Cheat::GodMode(on) => {
            GOD.store(on, Relaxed);
            god_mode_set(on);
            if !on {
                return Ok(format!("Off ({} refills while on).", GOD_REFILLS.load(Relaxed)));
            }
            GOD_REFILLS.store(0, Relaxed);
            GOD_LAST.store(0, Relaxed);
            Ok(match health(base, ped) {
                Some((now, most)) => format!("On: the health ({now:.0} of {most:.0}) is refilled whenever it drops, at most every 250 ms."),
                None => "On (the health could not be read).".to_owned(),
            })
        }
    }
}

/// God mode's refill, on the game's update: the heal's refill when the
/// health is below its most and the heal's guard allows it.
fn god_tick(base: usize) {
    if !GOD.load(Relaxed) {
        return;
    }
    let ped = peek(base + PLAYER_PED, 8).unwrap_or(0) as usize;
    let Some(id) = (ped != 0).then(|| peek(ped + ENTITY_ID, 4)).flatten() else { return };
    type Guard = unsafe extern "system" fn(u32) -> u8;
    // SAFETY (both calls): the heal's guard and refill (compared at load),
    // as the heal cheat calls them, on the game's update.
    if unsafe { game::<Guard>(base, HEAL_GUARD)(id as u32) } & 1 != 0 {
        return;
    }
    let Some((was, most)) = health(base, ped) else { return };
    if was >= most {
        return;
    }
    unsafe { game::<Entity>(base, REFILL_HEALTH)(ped) };
    let n = GOD_REFILLS.fetch_add(1, Relaxed) + 1;
    let now = health(base, ped).map_or(f32::NAN, |h| h.0);
    let text = format!("On: health refilled {n} times so far (the last {was:.0} -> {now:.0} of {most:.0}).");
    // The log at most every 10 s (the refills can come several a second).
    let ms = millis_since_start();
    if ms.saturating_sub(GOD_LOGGED.load(Relaxed)) >= 10_000 {
        GOD_LOGGED.store(ms, Relaxed);
        tracing::info!(refills = n, was, now, most, "title cheats: god mode refilled the player's health");
    }
    feed::cheat_outcome(Cheat::GodMode(true), Outcome::Applied, text);
}

/// The request the ped spawn reads, as the game's own player builder fills it
/// (`+0x2363a00`), but not for the player: zeroed, then the game's default
/// initialisers, then its fields. Aligned, as the game's code moves it by 16/32 bytes.
#[repr(C, align(32))]
struct PedRequest([u8; 0x200]);

/// A position the ped spawn reads (three floats, a fourth of padding).
#[repr(C, align(16))]
struct Position([f32; 4]);

/// The player's world position and forward vector: the ped's cell-local position
/// (ped+0x70) on its cell (the packed word at +0x7c: x low, y high, 32 m each).
fn player_world(ped: usize) -> Option<([f32; 3], [f32; 3])> {
    let f = |at: usize| peek(ped + at, 4).map(|v| f32::from_bits(v as u32));
    let cell = peek(ped + 0x7c, 4)? as u32;
    let (cx, cy) = (f32::from(cell as u16 as i16), f32::from((cell >> 16) as u16 as i16));
    let pos = [cx * CELL_M + f(0x70)?, cy * CELL_M + f(0x74)?, f(0x78)?];
    let fwd = [f(0x50)?, f(0x54)?, f(0x58)?];
    (pos.iter().chain(&fwd).all(|v| v.is_finite())).then_some((pos, fwd))
}

/// The story character's model the swapped spawn uses by default ([`SwapOptions`]).
const STORY_MODEL: u32 = 4654;

static TEST_PEDS: AtomicUsize = AtomicUsize::new(0);
/// A test ped is asked for and waits for the game's own next ped spawn (the hook,
/// `victory_loader::spawn_hook`, runs [`spawn_point`] there).
static SPAWN_PENDING: AtomicBool = AtomicBool::new(false);

/// The Cheats tab's click: the ped is not made here, on whichever thread ran the
/// closure (a first try did, with the game's complete spawn, and crashed the game),
/// but inside the game's own next ped spawn, as one more of its pedestrians.
fn ask_test_spawn() -> Result<String, String> {
    if victory_loader::spawn_hook::hooked() != Some(Ok(())) {
        return Err("The hook in the game's ped spawn is not in place (it is installed at the start, with VICTORY_MP_SPAWNTEST=1; the log says why if it failed).".to_owned());
    }
    if TEST_PEDS.load(Relaxed) as u32 >= TEST_PEDS_MAX {
        return Err(format!("Already made {TEST_PEDS_MAX} test peds this run (restart the game for more)."));
    }
    let opts = SwapOptions::load();
    if !opts.old && opts.mode != "pos" {
        // The model's variation assets asked for now, on the game's update, so that they are in
        // by the time the swapped spawn builds the ped from them.
        let base = BASE.load(Relaxed);
        let index = if opts.index != 0 { opts.index } else { own_model(base, opts.model)?.1 };
        let desc: &'static Descriptor = Box::leak(Box::new(descriptor_for(base, index, &opts)));
        *PREPARED.lock().unwrap_or_else(|e| e.into_inner()) = Some((index, std::ptr::from_ref(desc) as usize, std::time::Instant::now()));
        tracing::info!(model_index = index & NO_MODEL, wait_s = opts.wait, model_loaded = model_loaded(base, index), ready = variation_ready(base, index, desc), "title cheats: the model's variation assets asked for; the swap waits for them");
    }
    SPAWN_PENDING.store(true, Relaxed);
    tracing::info!("title cheats: a test ped waits for the game's next ped spawn");
    Ok("Waiting for the game's own next ped spawn (a pedestrian appearing near you); the ped is made there. Stand where people walk.".to_owned())
}

/// The model index and the variation descriptor asked for at the SPAWN press, and when.
static PREPARED: std::sync::Mutex<Option<(u32, usize, std::time::Instant)>> = std::sync::Mutex::new(None);

/// Whether the assets asked for at the press have had their time (`wait=`).
/// And whether the game says they are in (`+0x32ac60`): a ped built before they were had no
/// body (2026-12-03: every story character made with "ready=false" was invisible, the ones with
/// "ready=true" were drawn). Not in after 20 s: the assets are asked for again.
fn prepared_ready(opts: &SwapOptions) -> bool {
    if opts.old || opts.mode == "pos" {
        return true;
    }
    let mut prepared = PREPARED.lock().unwrap_or_else(|e| e.into_inner());
    let Some((index, desc, at)) = *prepared else { return false };
    if at.elapsed().as_secs_f32() < opts.wait {
        return false;
    }
    let base = BASE.load(Relaxed);
    // SAFETY: a descriptor leaked when it was asked for, never freed.
    if variation_ready(base, index, unsafe { &*(desc as *const Descriptor) }) {
        return true;
    }
    if at.elapsed() > Duration::from_secs(20) {
        let fresh: &'static Descriptor = Box::leak(Box::new(descriptor_for(base, index, opts)));
        *prepared = Some((index, std::ptr::from_ref(fresh) as usize, std::time::Instant::now()));
        tracing::info!(model_index = index & NO_MODEL, model_loaded = model_loaded(base, index), "title cheats: the model's variation assets were not in after 20 s; asked for again");
    }
    false
}

/// What the game's ped spawns look like, for finding which are on foot and which are not (the
/// first 400 of a run; `VICTORY_MP_LOG_SPAWNS=0` leaves it out): the model index and its flag
/// bits, the third argument, and the request's fields the spawn reads.
fn log_spawn(saved: *mut usize) {
    static LOGGED: AtomicUsize = AtomicUsize::new(0);
    static OFF: OnceLock<bool> = OnceLock::new();
    if saved.is_null() || *OFF.get_or_init(|| std::env::var("VICTORY_MP_LOG_SPAWNS").is_ok_and(|v| v.trim() == "0")) {
        return;
    }
    // SAFETY: the stub's saved registers (r9 r8 rdx rcx in memory order).
    let (request, r8, descriptor, model) = unsafe { (saved.read(), saved.add(1).read(), saved.add(2).read(), saved.add(3).read() as u32) };
    note_spawn(request);
    if LOGGED.fetch_add(1, Relaxed) >= 400 {
        return;
    }
    // Above the four saved registers is the spawn's return address: who in the game asked
    // for this ped (the story characters' creation is the path to copy).
    // SAFETY: the stub's frame: the call into the patched function pushed it just above.
    let caller = unsafe { saved.add(4).read() }.wrapping_sub(BASE.load(Relaxed));
    // A rough trace: the words on the stack above that point into the image's code (return
    // addresses, mostly), the first eight.
    let base = BASE.load(Relaxed);
    let trace: Vec<String> = (5..160)
        // SAFETY: the stack of the thread running this, above our frame, well within it.
        .map(|i| unsafe { saved.add(i).read() })
        .filter(|w| *w > base + 0x1000 && *w < base + 0x0800_0000)
        .take(8)
        .map(|w| format!("+{:#x}", w - base))
        .collect();
    let at = |off: usize, n: usize| peek(request + off, n).unwrap_or(u64::MAX);
    let desc = (0..12).map(|i| peek(descriptor + i, 1).unwrap_or(0) as u8).collect::<Vec<_>>();
    let f = |off: usize| f32::from_bits(at(off, 4) as u32);
    tracing::info!(
        model = model & NO_MODEL,
        flags = model >> 22,
        caller = format_args!("+{caller:#x}"),
        trace = %trace.join(" "),
        r8 = format_args!("{r8:#x}"),
        kind = at(0, 2),
        b8 = at(8, 1),
        b9 = at(9, 1),
        b60 = at(0x60, 1),
        b62 = at(0x62, 1),
        b63 = at(0x63, 1),
        b6f = at(0x6f, 1),
        w74 = format_args!("{:#x}", at(0x74, 4)),
        w78 = format_args!("{:#x}", at(0x78, 4)),
        b94 = at(0x94, 1),
        w164 = format_args!("{:#x}", at(0x164, 4)),
        x = f(0x40),
        y = f(0x44),
        z = f(0x48),
        ?desc,
        "title cheats: ped spawn"
    );
}

/// What a spawn asked for, by the request's fields that may tell a ped that stands (a scenario:
/// a phone, a smoke) from one that walks: its kind word, its type and behaviour bytes, whether it
/// was made for a slot (`+0x78` set) and the word at `+0x164`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct SpawnKey {
    kind: u16,
    b8: u8,
    b9: u8,
    slot: bool,
    w164: u32,
}

/// The spawns of the last seconds (when, where, what), for [`spawn_census`] to find the ped each
/// made, and the peds followed for 10 s after (address, id, start, what, when).
static SPAWN_RING: std::sync::Mutex<Vec<(std::time::Instant, [f32; 3], SpawnKey)>> = std::sync::Mutex::new(Vec::new());

fn note_spawn(request: usize) {
    if request == 0 {
        return;
    }
    let at = |off: usize, n: usize| peek(request + off, n).unwrap_or(0);
    let f = |off: usize| f32::from_bits(at(off, 4) as u32);
    let key = SpawnKey {
        kind: at(0, 2) as u16,
        b8: at(8, 1) as u8,
        b9: at(9, 1) as u8,
        slot: at(0x78, 4) as u32 != u32::MAX,
        w164: at(0x164, 4) as u32,
    };
    let mut ring = SPAWN_RING.lock().unwrap_or_else(|e| e.into_inner());
    ring.retain(|(t, _, _)| t.elapsed() < Duration::from_secs(6));
    if ring.len() < 400 {
        ring.push((std::time::Instant::now(), [f(0x40), f(0x44), f(0x48)], key));
    }
}

/// Once a second, from the multiplayer mod's thread: new peds are matched to the spawn that made
/// them (within 3 m of its position, within 6 s), followed for 10 s, and how far they went is
/// added up by what their spawn asked for; every 60 s the table is logged ("which spawns
/// stand"). `VICTORY_MP_SPAWN_CENSUS=0` leaves it out.
pub(crate) fn spawn_census() {
    use std::collections::HashMap;
    struct Census {
        last: Option<std::time::Instant>,
        logged: Option<std::time::Instant>,
        seen: std::collections::HashSet<u32>,
        follow: HashMap<u32, (usize, [f32; 3], SpawnKey, std::time::Instant, f32)>,
        table: HashMap<SpawnKey, (u32, f32, u32)>,
        new_peds: u32,
        matched: u32,
        nearest: f32,
    }
    static STATE: std::sync::Mutex<Option<Census>> = std::sync::Mutex::new(None);
    static OFF: OnceLock<bool> = OnceLock::new();
    if *OFF.get_or_init(|| std::env::var("VICTORY_MP_SPAWN_CENSUS").is_ok_and(|v| v.trim() == "0")) {
        return;
    }
    let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let st = guard.get_or_insert_with(|| Census { last: None, logged: Some(std::time::Instant::now()), seen: Default::default(), follow: HashMap::new(), table: HashMap::new(), new_peds: 0, matched: 0, nearest: f32::MAX });
    if st.last.is_some_and(|l| l.elapsed() < Duration::from_secs(1)) {
        return;
    }
    st.last = Some(std::time::Instant::now());
    let base = BASE.load(Relaxed);
    let player = peek(base + PLAYER_PED, 8).unwrap_or(0) as usize;
    let (Some(pool), class) = (peek(base + PED_POOL, 8).map(|p| p as usize), peek(player, 8)) else { return };
    let (Some(storage), Some(elem), Some(capacity)) = (peek(pool, 8).map(|v| v as usize), peek(pool + 8, 4).map(|v| v as usize), peek(pool + 0xc, 4).map(|v| v as usize)) else { return };
    if player == 0 || storage == 0 || elem == 0 || elem > 0x10000 || capacity > 100_000 {
        return;
    }
    let ring = SPAWN_RING.lock().unwrap_or_else(|e| e.into_inner()).clone();
    for i in 0..capacity {
        let p = storage + i * elem;
        if p == player || peek(p, 8) != class {
            continue;
        }
        let id = peek(p + ENTITY_ID, 4).unwrap_or(0) as u32;
        if id == 0 || !st.seen.insert(id) {
            continue;
        }
        let Some((at, _)) = player_world(p) else { continue };
        st.new_peds += 1;
        for (_, s, _) in &ring {
            st.nearest = st.nearest.min(((s[0] - at[0]).powi(2) + (s[1] - at[1]).powi(2)).sqrt());
        }
        if let Some((_, _, key)) = ring.iter().find(|(_, s, _)| ((s[0] - at[0]).powi(2) + (s[1] - at[1]).powi(2)).sqrt() < 3.0) {
            st.follow.insert(id, (p, at, *key, std::time::Instant::now(), 0.0));
            st.matched += 1;
        }
    }
    if st.seen.len() > 20_000 {
        st.seen.clear();
    }
    // Followed ones: the farthest they got from where they appeared, over 10 s.
    let mut done = Vec::new();
    for (id, (p, start, key, since, far)) in st.follow.iter_mut() {
        let alive = peek(*p, 8) == class && peek(*p + ENTITY_ID, 4).unwrap_or(0) as u32 == *id;
        if let Some((at, _)) = alive.then(|| player_world(*p)).flatten() {
            *far = far.max(((at[0] - start[0]).powi(2) + (at[1] - start[1]).powi(2)).sqrt());
        }
        if !alive || since.elapsed() >= Duration::from_secs(10) {
            done.push((*id, *key, *far, alive));
        }
    }
    for (id, key, far, alive) in done {
        st.follow.remove(&id);
        if alive {
            static SAID: AtomicUsize = AtomicUsize::new(0);
            if SAID.fetch_add(1, Relaxed) < 60 {
                tracing::info!(id = format_args!("{id:#x}"), far_m = far, b8 = key.b8, b9 = key.b9, kind = key.kind, "title cheats: spawn census: a followed ped");
            }
            let e = st.table.entry(key).or_insert((0, 0.0, 0));
            e.0 += 1;
            e.1 += far;
            e.2 += u32::from(far < 1.0);
        }
    }
    if st.logged.is_some_and(|l| l.elapsed() >= Duration::from_secs(60)) {
        st.logged = Some(std::time::Instant::now());
        tracing::info!(new_peds = st.new_peds, matched = st.matched, nearest_spawn_m = st.nearest, ring = ring.len(), following = st.follow.len(), kinds = st.table.len(), "title cheats: spawn census, the last 60 s");
        (st.new_peds, st.matched, st.nearest) = (0, 0, f32::MAX);
        let mut rows: Vec<_> = st.table.iter().collect();
        rows.sort_by_key(|r| std::cmp::Reverse(r.1.0));
        for (k, (n, sum, still)) in rows.iter().take(25) {
            tracing::info!(
                kind = k.kind, b8 = k.b8, b9 = k.b9, slot = k.slot, w164 = format_args!("{:#x}", k.w164),
                peds = n, avg_m = sum / *n as f32, stood = still,
                "title cheats: spawn census: how far peds of this spawn got in 10 s"
            );
        }
    }
}

/// The game's ped spawn (`+0xdc3fb0`) was called, on its thread, in its own spawn
/// context (`victory_loader::spawn_hook`): with a test ped asked for, it is made now, once.
/// Only an atomic load otherwise (the game spawns pedestrians often).
pub(crate) fn spawn_point(saved: *mut usize) {
    log_spawn(saved);
    if RELEASE_PENDING.swap(false, Relaxed) {
        release_requests(BASE.load(Relaxed));
    }
    if !SPAWN_PENDING.load(Relaxed) {
        return;
    }
    thread_local! {
        static INSIDE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    // Our own spawn calls the game's, which comes back here: let it through.
    if INSIDE.with(|i| i.replace(true)) {
        return;
    }
    // The spawn's third argument is non-null when the ped is made for something (2026-12-02: the
    // swapped ped was a driver, in a car 54 m away): the swap waits for one made on foot.
    let opts = SwapOptions::live();
    let on_foot = saved.is_null() || opts.old || !opts.foot || {
        // SAFETY: the stub's saved registers (r9 r8 rdx rcx in memory order).
        unsafe {
            // A ped made for a vehicle seat or the like has its request's +0x78 set (the game
            // writes it to the ped's +0xf8); an ordinary walker's is -1 (2026-12-02: the three
            // swapped peds with it set were car occupants that were gone within seconds, the
            // one with -1 walked about next to the player for as long as it was watched).
            let request = saved.read();
            request != 0
                && (peek(request + 0x78, 4).unwrap_or(0) as u32) == 0xffff_ffff
                && (opts.types.is_empty() || opts.types.contains(&(peek(request + 8, 1).unwrap_or(0) as u8)))
        }
    };
    if on_foot && prepared_ready(&opts) && SPAWN_PENDING.swap(false, Relaxed) {
        let base = BASE.load(Relaxed);
        let player = peek(base + PLAYER_PED, 8).unwrap_or(0) as usize;
        tracing::info!(thread = crate::mp_hooks::thread_id(), "title cheats: the game's ped spawn ran; making the test ped inside it");
        // (A panic must not unwind into the game's code.)
        let done = std::panic::catch_unwind(|| {
            if player == 0 {
                Err("No player in the world yet.".to_owned())
            } else if opts.old {
                spawn_test_ped(base, player)
            } else {
                swap_spawn(base, player, saved)
            }
        })
        .unwrap_or_else(|_| Err("a panic in our code".to_owned()));
        match done {
            Ok(text) => {
                tracing::info!(what = %text, "title cheats: made by the game");
                feed::cheat_outcome(Cheat::SpawnTestPed, Outcome::Applied, text);
            }
            Err(why) => {
                tracing::info!(why = %why, "title cheats: not made");
                feed::cheat_outcome(Cheat::SpawnTestPed, Outcome::Refused, why);
            }
        }
    }
    INSIDE.with(|i| i.set(false));
}
/// What the swapped spawn changes, read from `%LOCALAPPDATA%\revictory\mpspawn.txt` at every
/// SPAWN press (lines `key=value`; `VICTORY_MP_SWAP`, `VICTORY_MP_PED_MODEL`,
/// `VICTORY_MP_SPAWN_FULL` still count when the file does not say). So the variations of the
/// test are made by editing a text file while the game runs, not by restarting it.
///
/// ```text
/// mode=full     what is changed: pos (only where it stands), model (and the model), full (and
///               the variation descriptor; the default)
/// foot=1        wait for a ped made on foot (0: the next one, a driver too)
/// flags=keep    keep the game's own flag bits of the model index (drop: the plain index)
/// ahead=4       metres in front of the player
/// model=0       0 the player's own character, 1 the other one
/// old=0         1: the old way (the complete spawn called from outside)
/// index=4654    the model index (4654, the story character that is drawn, the default; 0: the
///               player's own, which is kept but not drawn)
/// desc=         its 12-byte variation descriptor, comma separated (empty: prepared here)
/// face=0        puppets face the remote player's heading (rows written; jittery for now)
/// putflag=1     the placement's second flag (0: it also resets the ped's movement, maybe)
/// goto=66d9ae0  the movement task class copied for following (vtable rva, hex)
/// goto_at=210;2c0  its target's offsets; goto_mbr=25c its speed's offset (0: none)
/// follow=1      puppets walk to the remote player (the game's go-to movement task)
/// snap=6        ...and are put there when farther than this (metres)
/// task=none,0,5;none,2,0  what (several, separated by ;) the puppet's AI is given: none|clone,TREE,PRIO[,VTABLE-RVA]
/// orphan=1      take the ped out of the ambient population's table (no wander, no removal)
/// types=        the spawn types swapped (byte 8; 29 stands, 26 walks; empty: any on foot)
/// req=8:22,9:0  bytes written into the spawn request last (offset:value)
/// story=1       puppets are story characters from a swapped spawn (0: a pedestrian taken)
/// plain=1       the request made like the player's creation's (kind 1, +0x94 bit 0 clear)
/// vflag=1       the variation request's last argument (1: as the player's creation)
/// reqcopy=ours  the request's own copies of model and descriptor: ours | none | game
/// wait=5        seconds from the press (the assets asked for) to the spawn that uses them
/// side=0        metres to the player's right of that place (negative: left)
/// pop=1         the population type it is made with (1: as the player and the story characters;
///               the crowd's 5 is removed by the game at will; 0: as the game asked)
/// place=after   request (in the spawn's request) | after (moved once it exists) | none
/// marker=0      1: the drawn figure over a test ped (0: only the real ped, if it is drawn)
/// ```
#[derive(Clone, Debug, PartialEq)]
struct SwapOptions {
    mode: String,
    foot: bool,
    keep_flags: bool,
    ahead: f32,
    model: usize,
    old: bool,
    marker: bool,
    /// Where the ped is put: `request` (in the game's spawn request: the game removed such a ped
    /// within 3 s, 2026-12-02), `after` (the game's spawn runs as it would, and the ped is moved
    /// with the game's own placement once it exists, as the pull cheat does), `none` (left).
    place: String,
    /// The population type the ped is made with (the request's first word, which the spawn
    /// copies to the ped's `+0xc0` and `+0xc2`): the game's crowd spawns ask 5 and removes such
    /// peds when it likes (a swapped one went within a second, 2026-12-03); the player and the
    /// story characters are made with 1. 0: as the game asked.
    pop: u16,
    /// Metres to the player's right of the place ahead (negative: left), so that the ped does
    /// not stand straight behind the player's head as the camera sees it.
    side: f32,
    /// Seconds between the SPAWN press, when the model's variation assets are requested, and the
    /// spawn that uses them (a ped made in the same instant as the request had no body drawn,
    /// 2026-12-03: the assets were not loaded yet).
    wait: f32,
    /// A model index to use instead of the player's (0: the player's), and its variation
    /// descriptor as 12 bytes (empty: prepared as the player creation does). For telling whether
    /// a swapped ped goes undrawn because of the protagonist's model or because of the swap.
    index: u32,
    desc: Vec<u8>,
    /// What the swap writes into the game's request's own copies of the model (`+0xc`) and the
    /// descriptor (`+0x54`), which the spawn's setup reads besides its arguments: `ours` (the
    /// swapped ones, the default), `none` (left empty, as the player's creation leaves them),
    /// `game` (left as the game set them: the crowd ped's).
    reqcopy: String,
    /// The last argument of the variation request: 1 as the player's creation passes, or the
    /// request kind the game's other creations pass (the request's byte 8).
    vflag: u8,
    /// Make the request like the player's creation's: its kind byte (`+0x8`) 1 and bit 0 of
    /// `+0x94` clear. With that bit set (every crowd request has it) the spawn leaves out its
    /// call of `+0x2a6520`, which the player's creation does not.
    plain: bool,
    /// Puppets face the remote player's heading (their rows written after each placement).
    face: bool,
    /// The placement's second flag (1 as the player creation passes; 0 also calls `+0x52ae3f0`).
    putflag: u8,
    /// Puppets are story characters made by a swapped spawn (0: the nearest pedestrian taken).
    story: bool,
    /// Bytes written into the game's spawn request last (`req=8:22,9:0`: offset:value, hex or
    /// decimal offsets below 0x168), for trying what the request's fields do without a build.
    req: Vec<(usize, u8)>,
    /// The spawns swapped: their ped type (the request's byte 8). The spawn census of
    /// 2026-12-03 (`spawn_census`): type 29 peds stood where they were made (8 of 8, 0 m in 10 s:
    /// a scenario, a phone or a smoke), type 26 walked off 30 to 70 m, type 9 drove. Empty: any.
    types: Vec<u8>,
    /// Take the made ped out of the ambient population's table (`orphan=1`), so that the
    /// population does not manage it (wander, remove).
    orphan: bool,
    /// What the puppet's AI is given once it is ours (`task=MODE,TREE,PRIO[,VT]`): `none` clears
    /// the tree's slot at that priority, `clone` gives it a copy of a task of class VT (a vtable
    /// rva, hex) taken from a ped near the player. Empty: nothing.
    task: String,
    /// Puppets walk to the remote player with the game's go-to movement task (`follow=1`),
    /// put there only when more than `snap` metres away; 0: put there every tick.
    follow: bool,
    snap: f32,
    /// The movement task class copied for following (a vtable rva), where its target is (its
    /// offsets, `;`-separated) and where its speed is (0: not written).
    goto_vt: usize,
    goto_at: Vec<usize>,
    goto_mbr: usize,
    /// The tree and priority the go-to task is given at (`goto_tree=`, `goto_prio=`).
    goto_tree: usize,
    goto_prio: u32,
    /// A setter the task's target is given through (`goto_set=` rva: `fn(task, &[x, y, z, 0])`,
    /// e.g. `+0x11e7630` for `+0x66d9ae0`, as the game's task builder `+0x11e6680` calls it);
    /// called once when the task is made and when the target moves more than a metre.
    goto_set: usize,
    /// Writes into the puppet's components every tick while the remote player moves
    /// (`move_poke=TYPE:OFF:KIND:VALUE;...`, hex type and offset; KIND f (f32), b (u8), i (u32))
    /// and while it stands (`idle_poke=`): for finding what the motion reads.
    move_poke: Vec<(usize, usize, char, f64)>,
    idle_poke: Vec<(usize, usize, char, f64)>,
}

impl SwapOptions {
    fn parse(text: &str) -> Self {
        let env = |k: &str| std::env::var(k).ok().map(|v| v.trim().to_owned());
        let mut o = Self {
            mode: env("VICTORY_MP_SWAP").unwrap_or_else(|| "full".to_owned()),
            foot: true,
            keep_flags: true,
            ahead: TEST_PED_AHEAD,
            model: env("VICTORY_MP_PED_MODEL").and_then(|v| v.parse().ok()).filter(|w| *w <= 1).unwrap_or(0),
            old: env("VICTORY_MP_SPAWN_FULL").is_some_and(|v| v == "1"),
            marker: false,
            place: "after".to_owned(),
            pop: 1,
            side: 0.0,
            wait: 5.0,
            // The story character the game itself makes at the start of play (2026-12-03: the
            // only model that, swapped in, the game both keeps and draws: a real character in
            // the player's clothes; the player's own 4652 is kept but never drawn, 4653 and the
            // crowd's models are removed within seconds).
            index: STORY_MODEL,
            desc: Vec::new(),
            reqcopy: "ours".to_owned(),
            vflag: 1,
            plain: true,
            // Writing the rows fights the ped's own turning (a blur of two facings, 2026-12-03);
            // off until its own heading is set the game's way.
            face: false,
            putflag: std::env::var("VICTORY_MP_PUT_FLAG").ok().and_then(|v| v.trim().parse().ok()).filter(|f| *f <= 1).unwrap_or(1),
            story: true,
            req: Vec::new(),
            // Any walker (2026-12-03: type 29 scenario peds are rare and their scenario pulls
            // them back to its spot; with their tasks cleared, walkers stand as well).
            types: Vec::new(),
            orphan: true,
            // The ambient behaviour (primary tree, default priority), the movement (movement
            // tree) and the secondary task cleared: the ped stands idle where it is put
            // (2026-12-03, seen standing for 30 s; with any of them left it walks in place).
            task: "none,0,5;none,2,0;none,1,1".to_owned(),
            // Off until an on-foot go-to class is known (2026-12-03: +0x66beff0 is a vehicle's:
            // it read the vehicle components of the ped it was given to and crashed the game).
            follow: false,
            snap: 6.0,
            goto_vt: 0,
            goto_at: vec![0x210],
            goto_mbr: 0,
            goto_tree: 2,
            goto_prio: 0,
            goto_set: 0,
            move_poke: Vec::new(),
            idle_poke: Vec::new(),
        };
        for line in text.lines() {
            let line = line.split('#').next().unwrap_or("");
            let Some((k, v)) = line.split_once('=') else { continue };
            let (k, v) = (k.trim(), v.trim());
            match k {
                "mode" if matches!(v, "pos" | "model" | "full") => o.mode = v.to_owned(),
                "foot" => o.foot = v != "0",
                "flags" => o.keep_flags = v != "drop",
                "ahead" => o.ahead = v.parse().ok().filter(|a: &f32| (0.5..=50.0).contains(a)).unwrap_or(o.ahead),
                "model" => o.model = v.parse().ok().filter(|w| *w <= 1).unwrap_or(o.model),
                "old" => o.old = v == "1",
                "marker" => o.marker = v == "1",
                "place" if matches!(v, "request" | "after" | "none") => o.place = v.to_owned(),
                "index" => o.index = v.parse().ok().filter(|i: &u32| *i < NO_MODEL).unwrap_or(o.index),
                "desc" => {
                    let b: Vec<u8> = v.split(|c: char| c == ',' || c.is_whitespace()).filter(|x| !x.is_empty()).filter_map(|x| x.parse().ok()).collect();
                    if b.len() == 12 {
                        o.desc = b;
                    }
                }
                "plain" => o.plain = v != "0",
                "face" => o.face = v != "0",
                "putflag" => o.putflag = v.parse().ok().filter(|f| *f <= 1).unwrap_or(o.putflag),
                "story" => o.story = v != "0",
                "orphan" => o.orphan = v != "0",
                "task" => o.task = v.to_owned(),
                "follow" => o.follow = v != "0",
                "goto" => o.goto_vt = usize::from_str_radix(v.trim_start_matches("0x"), 16).unwrap_or(0),
                "goto_at" => o.goto_at = v.split(';').filter_map(|x| usize::from_str_radix(x.trim().trim_start_matches("0x"), 16).ok()).filter(|x| *x < 0x400).collect(),
                "goto_set" => o.goto_set = usize::from_str_radix(v.trim_start_matches("0x"), 16).unwrap_or(0),
                "goto_tree" => o.goto_tree = v.parse().ok().filter(|t: &usize| *t <= 3).unwrap_or(o.goto_tree),
                "goto_prio" => o.goto_prio = v.parse().ok().filter(|p: &u32| *p <= 6).unwrap_or(o.goto_prio),
                "move_poke" => o.move_poke = parse_pokes(v),
                "idle_poke" => o.idle_poke = parse_pokes(v),
                "goto_mbr" => o.goto_mbr = usize::from_str_radix(v.trim_start_matches("0x"), 16).unwrap_or(0).min(0x3fc),
                "snap" => o.snap = v.parse().ok().filter(|s: &f32| (0.5..=100.0).contains(s)).unwrap_or(o.snap),
                "types" => o.types = v.split(',').filter_map(|x| x.trim().parse().ok()).collect(),
                "req" => {
                    o.req = v
                        .split(',')
                        .filter_map(|pair| {
                            let (a, b) = pair.trim().split_once(':')?;
                            let a = a.trim();
                            let off = if let Some(h) = a.strip_prefix("0x") { usize::from_str_radix(h, 16).ok()? } else { a.parse().ok()? };
                            (off < 0x168).then_some((off, b.trim().parse().ok()?))
                        })
                        .collect();
                }
                "vflag" => o.vflag = v.parse().unwrap_or(o.vflag),
                "reqcopy" if matches!(v, "ours" | "none" | "game") => o.reqcopy = v.to_owned(),
                "wait" => o.wait = v.parse().ok().filter(|w: &f32| (0.0..=120.0).contains(w)).unwrap_or(o.wait),
                "side" => o.side = v.parse().ok().filter(|s: &f32| s.abs() <= 20.0).unwrap_or(o.side),
                "pop" => o.pop = v.parse().ok().filter(|p: &u16| *p <= 15).unwrap_or(o.pop),
                _ => {}
            }
        }
        o
    }

    /// Whether the cartoon marker is drawn over the test peds (looked at once a second).
    fn marker_on() -> bool {
        Self::live().marker
    }

    /// The options as the file says them, read at most once a second (for what runs often).
    fn live() -> Self {
        static CACHE: std::sync::Mutex<Option<(std::time::Instant, SwapOptions)>> = std::sync::Mutex::new(None);
        let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, o)) = &*cache
            && at.elapsed() < Duration::from_secs(1)
        {
            return o.clone();
        }
        let o = Self::load();
        *cache = Some((std::time::Instant::now(), o.clone()));
        o
    }

    fn load() -> Self {
        let text = std::env::var_os("LOCALAPPDATA")
            .map(|d| std::path::PathBuf::from(d).join("revictory").join("mpspawn.txt"))
            .and_then(|p| std::fs::read_to_string(p).ok())
            .unwrap_or_default();
        Self::parse(&text)
    }
}

/// The player's own model: its hash from the game's configuration (`VICTORY_MP_PED_MODEL=1`: the
/// other main character's), and its index in the model registry.
fn own_model(base: usize, which: usize) -> Result<(u64, u32), String> {
    let hash = (|| {
        let root = peek(base + CONFIG_ROOT, 8)? as usize;
        let list = peek(root + 0x20, 8)? as usize;
        // 1 is the other main character (the second hash, 0x10 on); the default 0 is the
        // player's own, whose model is certainly loaded.
        peek(list + 0x390 + 0x10 * which, 8)
    })()
    .filter(|h| *h != 0)
    .ok_or("the player's model hash cannot be found in the game's configuration")?;
    type Lookup = unsafe extern "system" fn(u64, *mut u32, u8) -> usize;
    let mut index = NO_MODEL;
    // SAFETY: the model registry's lookup (compared at load), as the player creation
    // calls it; it writes the index into ours.
    unsafe { game::<Lookup>(base, MODEL_LOOKUP)(hash, &mut index, 0) };
    if index & NO_MODEL == NO_MODEL {
        return Err(format!("The game has no model for the player's hash {hash:#018x}; not made."));
    }
    Ok((hash, index))
}

/// The model's variation descriptor (12 bytes), prepared as the game's player creation does it
/// before its spawn: `+0x5b56080(&desc, index, 0)`; then `+0x5b56120(index, 0)` gives the model's
/// first variation record (null: none), and with it `+0x75e940(&desc, index, record[0])` makes
/// the descriptor proper; then `+0x5bafa20(&buf, index, &desc, 1)`.
fn prepare_descriptor(base: usize, model: u32) -> Descriptor {
    let mut desc = Descriptor([0u8; 32]);
    type Prep = unsafe extern "system" fn(*mut Descriptor, u32, u32);
    type Record = unsafe extern "system" fn(u32, u32) -> *const u32;
    type Request = unsafe extern "system" fn(*mut u8, u32, *const Descriptor, u8);
    // SAFETY: the game's four preparation functions (compared at load), called with the
    // arguments its player creation passes, in its order, on buffers larger than what it
    // gives them; on the game's own spawn call-in.
    unsafe {
        game::<Prep>(base, VARIATION_DESC)(&mut desc, model, 0);
        let record = game::<Record>(base, VARIATION_LOOKUP)(model, 0);
        if !record.is_null() {
            let mut proper = Descriptor([0u8; 32]);
            game::<Prep>(base, VARIATION_KEY)(&mut proper, model, record.read_unaligned());
            desc.0[..12].copy_from_slice(&proper.0[..12]);
        }
        // The request the game's player creation holds through the spawn and releases after: the
        // game may keep this buffer's address (it is the handle of the model's variation
        // assets), so it is not a local that is gone when this returns (2026-12-02: the swapped
        // ped's body was not drawn, only a prop; a dangling handle is one reason it might not).
        let more = request_buffer(base);
        game::<Request>(base, VARIATION_REQUEST)(more, model, &desc, SwapOptions::load().vflag);
    }
    tracing::info!(descriptor = ?&desc.0[..12], "title cheats: the model's variation descriptor, prepared as the game's player creation does");
    desc
}

#[repr(C, align(16))]
struct Descriptor([u8; 32]);

/// The game's answer to "are this variation's assets in" (`VARIATION_READY`).
fn variation_ready(base: usize, index: u32, desc: &Descriptor) -> bool {
    type Ready = unsafe extern "system" fn(u32, *const Descriptor, u32) -> u8;
    // SAFETY: the game's own query (compared at load), as its ped creation asks it.
    unsafe { game::<Ready>(base, VARIATION_READY)(index & NO_MODEL, desc, 0) & 1 != 0 }
}

/// The variation requests made and not yet released (their buffers, leaked: the game may keep
/// their addresses while they are live).
static REQUESTS: std::sync::Mutex<Vec<usize>> = std::sync::Mutex::new(Vec::new());
/// The swapped spawn has used its request: the next spawn call releases it.
static RELEASE_PENDING: AtomicBool = AtomicBool::new(false);

/// A buffer for a new variation request, the ones before it released first (a request is asked
/// again when its variation did not come, and one asked for an earlier press is not needed).
fn request_buffer(base: usize) -> *mut u8 {
    release_requests(base);
    let more: &'static mut [u64; 8] = Box::leak(Box::new([0u64; 8]));
    let at = more.as_mut_ptr().cast::<u8>();
    REQUESTS.lock().unwrap_or_else(|e| e.into_inner()).push(at as usize);
    at
}

/// Releases every live variation request, as the player's creation does after its spawn.
fn release_requests(base: usize) {
    let old: Vec<usize> = std::mem::take(&mut *REQUESTS.lock().unwrap_or_else(|e| e.into_inner()));
    type Release = unsafe extern "system" fn(*mut u8);
    for r in &old {
        // SAFETY: a request the game's `+0x5bafa20` filled in, released once (taken from the list).
        unsafe { game::<Release>(base, VARIATION_RELEASE)(*r as *mut u8) };
    }
    if !old.is_empty() {
        tracing::info!(count = old.len(), "title cheats: variation requests released");
    }
}

fn parse_pokes(v: &str) -> Vec<(usize, usize, char, f64)> {
    v.split(';')
        .filter_map(|p| {
            let mut it = p.trim().split(':');
            let ty = usize::from_str_radix(it.next()?.trim_start_matches("0x"), 16).ok()?;
            let off = usize::from_str_radix(it.next()?.trim_start_matches("0x"), 16).ok()?;
            let kind = it.next()?.chars().next()?;
            let val: f64 = it.next()?.parse().ok()?;
            (ty < 0x1f8 && off < 0x2000 && matches!(kind, 'f' | 'b' | 'i')).then_some((ty, off, kind, val))
        })
        .collect()
}

/// Writes `pokes` into `ped`'s components (`move_poke=`, `idle_poke=`); `{speed}` style values are
/// not supported: a value of -1 for an `f` write means the remote player's speed.
fn poke_ped(base: usize, ped: usize, pokes: &[(usize, usize, char, f64)], speed: f32, heading: f32) {
    let (hs, hc) = heading.sin_cos();
    let Some(id) = peek(ped + ENTITY_ID, 4).map(|v| v as u32) else { return };
    for &(ty, off, kind, val) in pokes {
        let Some(c) = component(base, id, ty) else { continue };
        let at = c + off;
        // SAFETY: a component of a live ped of the game's (found through its entity tables),
        // written as the setting says, on the game's update (a debugging aid).
        unsafe {
            match kind {
                // -1: the speed; -2 and -3: the velocity's x and y (speed along the heading).
                'f' => (at as *mut f32).write_volatile(if val == -1.0 {
                    speed
                } else if val == -2.0 {
                    speed * hc
                } else if val == -3.0 {
                    speed * hs
                } else {
                    val as f32
                }),
                'b' => (at as *mut u8).write_volatile(val as u8),
                _ => (at as *mut u32).write_volatile(val as u32),
            }
        }
    }
}

/// The game's answer to "is this model loaded" (`MODEL_LOADED`).
fn model_loaded(base: usize, index: u32) -> bool {
    type Loaded = unsafe extern "system" fn(u32) -> u8;
    // SAFETY: the game's own query (compared at load), as its ped creation asks it.
    unsafe { game::<Loaded>(base, MODEL_LOADED)(index & NO_MODEL) & 1 != 0 }
}

/// The descriptor `desc=` gives (its assets still asked for with it), else one prepared here.
fn descriptor_for(base: usize, index: u32, opts: &SwapOptions) -> Descriptor {
    if opts.desc.len() != 12 {
        return prepare_descriptor(base, index);
    }
    let mut d = Descriptor([0u8; 32]);
    d.0[..12].copy_from_slice(&opts.desc);
    type Request = unsafe extern "system" fn(*mut u8, u32, *const Descriptor, u8);
    let more = request_buffer(base);
    // SAFETY: as in `prepare_descriptor`: the game's variation request, compared at load.
    unsafe { game::<Request>(base, VARIATION_REQUEST)(more, index & NO_MODEL, &d, opts.vflag) };
    tracing::info!(index = index & NO_MODEL, descriptor = ?&d.0[..12], "title cheats: the descriptor given in mpspawn.txt");
    d
}

/// Where the swapped spawn put its ped (and when asked): the mod looks for the ped there once the
/// game's spawn has returned, and keeps it in [`TEST_PED_LIST`].
/// The swapped ped is moved next to the player once it is found (`place=after`).
static SWAP_MOVE_AFTER: AtomicBool = AtomicBool::new(false);

static SWAP_TARGET: std::sync::Mutex<Option<([f32; 3], std::time::Instant)>> = std::sync::Mutex::new(None);

/// The swapped ped under watch: its address, its entity id, when it began, when it was last logged.
static WATCH: std::sync::Mutex<Option<(usize, u32, std::time::Instant, Option<std::time::Instant>)>> = std::sync::Mutex::new(None);

/// For 45 s after a swapped spawn, once a second: the ped's state (is it still the same entity,
/// where, how far from the player, the words that differ between a drawn ped and one that is
/// not) and the peds near the player, to read afterwards from the log what became of it.
fn watch_swapped() {
    let mut watch = WATCH.lock().unwrap_or_else(|e| e.into_inner());
    let Some((ped, id, began, last)) = *watch else { return };
    if began.elapsed() > Duration::from_secs(45) {
        *watch = None;
        return;
    }
    if last.is_some_and(|l| l.elapsed() < Duration::from_secs(1)) {
        return;
    }
    *watch = Some((ped, id, began, Some(std::time::Instant::now())));
    let base = BASE.load(Relaxed);
    let player = peek(base + PLAYER_PED, 8).unwrap_or(0) as usize;
    let same = peek(ped + ENTITY_ID, 4).unwrap_or(0) as u32 == id && player != 0 && peek(ped, 8) == peek(player, 8);
    let me = player_world(player).map(|p| p.0);
    let there = if same { player_world(ped).map(|p| p.0) } else { None };
    let dist = me.zip(there).map(|(a, b)| ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt());
    let w = |off: usize| format!("{:#x}", peek(ped + off, 8).unwrap_or(0));
    tracing::info!(
        secs = began.elapsed().as_secs(),
        same,
        ?there,
        ?dist,
        w18 = %w(0x18),
        w28 = %w(0x28),
        w30 = %w(0x30),
        we8 = %w(0xe8),
        wf0 = %w(0xf0),
        wf8 = %w(0xf8),
        primary = %task_tree(base, ped, 0).map_or(String::new(), |tr| (0..12).map(|i| format!("{:x}", peek(peek(tr + 0x20 + i * 8, 8).unwrap_or(0) as usize, 8).map_or(0, |v| (v as usize).wrapping_sub(base)) & 0xfff_ffff)).collect::<Vec<_>>().join(" ")),
        "title cheats: watching the swapped ped"
    );
    // Once, a few seconds on, what the game has made of the ped, to put beside the player's.
    if same && began.elapsed().as_secs() == 4 {
        dump_ped("swapped+4s", ped);
    }
    if let (Some(me), true) = (me, began.elapsed().as_secs() % 5 == 0) {
        census(base, player, me);
    }
}

/// The peds within 15 m of `pos`, one line: address, entity id, distance, its intelligence
/// object and the word at +0xf8.
fn census(base: usize, player: usize, pos: [f32; 3]) {
    let (Some(pool), class) = (peek(base + PED_POOL, 8).map(|p| p as usize), peek(player, 8)) else { return };
    let (Some(storage), Some(elem), Some(capacity)) = (peek(pool, 8).map(|v| v as usize), peek(pool + 8, 4).map(|v| v as usize), peek(pool + 0xc, 4).map(|v| v as usize)) else { return };
    if storage == 0 || elem == 0 || elem > 0x10000 || capacity > 100_000 {
        return;
    }
    let mut near = Vec::new();
    for i in 0..capacity {
        let p = storage + i * elem;
        if p == player || peek(p, 8) != class || peek(p + ENTITY_ID, 4).unwrap_or(0) == 0 {
            continue;
        }
        let Some((at, _)) = player_world(p) else { continue };
        let d = ((at[0] - pos[0]).powi(2) + (at[1] - pos[1]).powi(2) + (at[2] - pos[2]).powi(2)).sqrt();
        if d <= 15.0 {
            near.push(format!("{p:#x}/id{}/{d:.0}m/ai{}/f8{}", peek(p + ENTITY_ID, 4).unwrap_or(0), u8::from(peek(p + 0x28, 8).unwrap_or(0) != 0), u8::from(peek(p + 0xf8, 8).unwrap_or(0) > 0xffff)));
        }
    }
    tracing::info!(count = near.len(), peds = %near.join(" "), "title cheats: peds within 15 m");
}

/// Whether the mod draws its cartoon figure over the test peds (`marker=1` in `mpspawn.txt`).
pub(crate) fn test_markers_on() -> bool {
    SwapOptions::marker_on()
}

/// Called every so often by the mod: finds the ped the swapped spawn made (a ped of the player's
/// class near the target) and keeps its address. Gives up after 15 s.
pub(crate) fn find_swapped() {
    watch_swapped();
    let mut target = SWAP_TARGET.lock().unwrap_or_else(|e| e.into_inner());
    let Some((at, since)) = *target else { return };
    if since.elapsed() > Duration::from_secs(15) {
        *target = None;
        tracing::info!("title cheats: the swapped spawn's ped was not found near the target within 15 s");
        return;
    }
    let base = BASE.load(Relaxed);
    let player = peek(base + PLAYER_PED, 8).unwrap_or(0) as usize;
    if player == 0 {
        return;
    }
    if let Some((ped, d)) = nearest_pedestrian(base, player, at, 3.0, &test_peds()) {
        keep_test_ped(ped);
        *target = None;
        let id = peek(ped + ENTITY_ID, 4).unwrap_or(0) as u32;
        *WATCH.lock().unwrap_or_else(|e| e.into_inner()) = Some((ped, id, std::time::Instant::now(), None));
        tracing::info!(ped = format_args!("{ped:#x}"), metres = d, "title cheats: the swapped spawn's ped found");
        orphan_ped(base, ped);
        dump_ped("swapped", ped);
        dump_ped("player", player);
        // Made for a remote player's puppet: it is that puppet's now.
        let for_player = SWAP_FOR.swap(-1, Relaxed);
        if for_player >= 0 {
            let mut puppets = PUPPETS.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(p) = puppets.iter_mut().find(|p| i32::from(p.player) == for_player) {
                p.ped = ped;
                p.ped_id = id;
                tracing::info!(player = for_player, ped = format_args!("{ped:#x}"), id, "title cheats: a story character stands for a remote player");
                orphan_ped(base, ped);
            }
            return;
        }
        let opts = SwapOptions::load();
        if SWAP_MOVE_AFTER.load(Relaxed)
            && let Some(to) = place_by(player, opts.ahead, opts.side)
        {
            // The pull cheat's own keeping: the game's update puts it there with the game's
            // placement, now and every so often, while it is still the same entity.
            *PULL_AT.lock().unwrap_or_else(|e| e.into_inner()) = Some(to);
            PULL_ID.store(id_of(ped), Relaxed);
            PULL_LAST.store(0, Relaxed);
            PULL_PED.store(ped, Relaxed);
            set_ticking(true);
            tracing::info!(ped = format_args!("{ped:#x}"), x = to[0], y = to[1], z = to[2], "title cheats: the swapped ped is kept next to the player (the pull's placement)");
        }
    }
}

fn id_of(ped: usize) -> u64 {
    peek(ped + ENTITY_ID, 4).unwrap_or(0)
}

/// The game's own next ped spawn, changed on its way in (`VICTORY_MP_SPAWN_FULL=1`: the old way,
/// the complete spawn called from here, whose ped was made but not drawn): the model becomes the
/// player's, its variation descriptor ours, and the position row of the game's own request the
/// place 4 m ahead of the player. The rest (the game's own setup, its lists, its drawing) is
/// the game's ordinary path, which a ped made from outside it lacked.
fn swap_spawn(base: usize, player: usize, saved: *mut usize) -> Result<String, String> {
    if TEST_PEDS.load(Relaxed) as u32 >= TEST_PEDS_MAX {
        return Err(format!("Already made {TEST_PEDS_MAX} test peds this run (each takes a slot; restart the game for more)."));
    }
    if saved.is_null() {
        return Err("the hook gave no registers to change".to_owned());
    }
    let (pos, fwd) = player_world(player).ok_or("the player's position cannot be read")?;
    let opts = SwapOptions::load();
    let (hash, index) = if opts.index != 0 { (0, opts.index) } else { own_model(base, opts.model)? };
    let len = (fwd[0] * fwd[0] + fwd[1] * fwd[1]).sqrt().max(1e-3);
    let at = [pos[0] + fwd[0] / len * opts.ahead, pos[1] + fwd[1] / len * opts.ahead, pos[2]];
    // How much of the spawn to change (`VICTORY_MP_SWAP`): "pos" only where the ped stands (the
    // game's own model, to tell a ped that is not drawn because of its model from one that is
    // not drawn at all), "model" also the model index (the game's own descriptor), anything
    // else (the default) the descriptor too.
    let how = opts.mode.clone();
    let mut spawned_at = at;
    // Lives for the rest of the run (at most three of them): the game may keep the pointer.
    // The descriptor asked for at the press (its assets have had `wait` seconds), else one now.
    let prepared = PREPARED.lock().unwrap_or_else(|e| e.into_inner()).take().filter(|(i, _, _)| *i == index);
    let desc: &'static Descriptor = match prepared {
        // SAFETY: a descriptor leaked at the press, never freed.
        Some((_, at, since)) => {
            tracing::info!(waited_s = since.elapsed().as_secs_f32(), ready = variation_ready(base, index, unsafe { &*(at as *const Descriptor) }), "title cheats: the swap uses the descriptor asked for at the press");
            unsafe { &*(at as *const Descriptor) }
        }
        None => Box::leak(Box::new(descriptor_for(base, index, &opts))),
    };
    // SAFETY: the stub's saved registers, r9 r8 rdx rcx in memory order: r9 is the request the
    // game built for this spawn (the layout the player builder and the spawn share: the
    // transform rows at +0x10, which `+0xb4a300` copies into the ped), rdx its variation
    // descriptor, rcx the model index. What is written here is what the spawn runs with.
    unsafe {
        let request = saved.read() as *mut u8;
        if request.is_null() {
            return Err("the game's spawn had no request".to_owned());
        }
        let (fx, fy) = (-fwd[0] / len, -fwd[1] / len);
        let rows: [f32; 16] = [fy, -fx, 0.0, 0.0, fx, fy, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, at[0], at[1], at[2], 0.0];
        if opts.pop != 0 {
            request.cast::<u16>().write_unaligned(opts.pop);
        }
        if opts.place == "request" {
            std::ptr::copy_nonoverlapping(rows.as_ptr().cast::<u8>(), request.add(0x10), 64);
        } else {
            // The ped is made where the game means it, and looked for there.
            let f = |off: usize| request.add(off).cast::<f32>().read_unaligned();
            spawned_at = [f(0x40), f(0x44), f(0x48)];
        }
        let (games_model, games_desc) = (saved.add(3).read() as u32, saved.add(2).read() as *const u8);
        tracing::info!(
            games_model,
            games_descriptor = ?if games_desc.is_null() { None } else { Some(std::slice::from_raw_parts(games_desc, 12).to_vec()) },
            how = %how,
            "title cheats: the spawn as the game made it"
        );
        if how != "pos" {
            // The game's own high bits of the index stay (the model index is the low 22 bits;
            // what is above is flags the game's spawn reads).
            let kept = if opts.keep_flags { games_model & !NO_MODEL } else { 0 };
            saved.add(3).write(((index & NO_MODEL) | kept) as usize);
        }
        if how != "pos" && how != "model" {
            saved.add(2).write(std::ptr::from_ref(desc) as usize);
        }
        let (old_model, old_desc) = (request.add(0xc).cast::<u32>().read_unaligned(), std::slice::from_raw_parts(request.add(0x54), 12).to_vec());
        if how != "pos" {
            match opts.reqcopy.as_str() {
                "ours" => {
                    request.add(0xc).cast::<u32>().write_unaligned(saved.add(3).read() as u32);
                    std::ptr::copy_nonoverlapping(saved.add(2).read() as *const u8, request.add(0x54), 12);
                }
                "none" => {
                    request.add(0xc).cast::<u32>().write_unaligned(NO_MODEL);
                    std::ptr::write_bytes(request.add(0x54), 0, 12);
                    // As the game's request initialiser leaves it (`+0x51e87f0`).
                    request.add(0x5c).cast::<u32>().write_unaligned(0xff03_0000);
                }
                _ => {}
            }
        }
        let (old_kind, old_94) = (request.add(8).read(), request.add(0x94).read());
        if opts.plain {
            request.add(8).write(1);
            request.add(0x94).write(old_94 & !1);
        }
        for (off, v) in &opts.req {
            request.add(*off).write(*v);
        }
        tracing::info!(old_model = format_args!("{old_model:#x}"), ?old_desc, reqcopy = %opts.reqcopy, old_kind, old_94, plain = opts.plain, req = ?opts.req, "title cheats: the request's own copies of model and descriptor");
    }
    TEST_PEDS.fetch_add(1, Relaxed);
    *SWAP_TARGET.lock().unwrap_or_else(|e| e.into_inner()) = Some((spawned_at, std::time::Instant::now()));
    // The ped holds its own variation once made: the request goes at the next spawn call, as the
    // player's creation releases its own right after its spawn.
    RELEASE_PENDING.store(true, Relaxed);
    SWAP_MOVE_AFTER.store(opts.place == "after", Relaxed);
    tracing::info!(hash = format_args!("{hash:#018x}"), model_index = index & NO_MODEL, x = at[0], y = at[1], z = at[2], "title cheats: the game's own spawn changed to the player's model, 4 m ahead");
    Ok("The game's own next pedestrian was changed into your character and placed 4 m ahead of you: look there. (The marker shows where it should be.)".to_owned())
}

/// The test peds the game made this run (their addresses), for the mod to watch: does the ped
/// still exist, where is it. A ped the game removed leaves its slot (the vtable word changes).
static TEST_PED_LIST: std::sync::Mutex<Vec<(usize, u32)>> = std::sync::Mutex::new(Vec::new());

/// Keeps a test ped: its address and its entity id, which tells the ped from whatever the game
/// puts in the slot after it (a removed ped's slot is reused, and a marker following the slot
/// then follows a pigeon or a passer-by).
/// The game's entity tables (see `mp_code::ecs`): archetypes at `+0xabbf3b0`, 0x238 bytes each.
const ARCHETYPES: usize = 0xabb_f3b0;
/// The intelligence component's type: its task trees are at `+0x650` (primary), `+0x658`,
/// `+0x660` (movement) and `+0x668` (motion); a tree keeps a task per priority at `+0x20`
/// (priority 5 holds the ped's default task: the ambient behaviour of a pedestrian, the player's
/// control of the player) and sets one with its vtable's `+0x40` (`+0x1121d90`, as the game's
/// player creation gives the player its default task). A task's vtable `+0x20` clones it.
const INTELLIGENCE: usize = 0x34;

fn component(base: usize, id: u32, ty: usize) -> Option<usize> {
    let arch = base + ARCHETYPES + ((id >> 17) & 0x1f) as usize * 0x238;
    let columns = peek(arch + 0x14, 4)? as usize;
    let col = peek(arch + 0x40 + ty, 1)? as usize;
    if col == 0xff || col >= columns || columns == 0 {
        return None;
    }
    let table = peek(arch + 0x20, 8)? as usize;
    let storage = peek(arch + 0x30, 8)? as usize;
    let slot = peek(table + ((id & 0x1ffff) as usize * columns + col) * 2, 2)? as usize;
    if slot == 0xffff || table == 0 || storage == 0 {
        return None;
    }
    Some(peek(storage + col * 16, 8)? as usize + slot * peek(storage + col * 16 + 8, 8)? as usize)
}

fn task_tree(base: usize, ped: usize, tree: usize) -> Option<usize> {
    let id = peek(ped + ENTITY_ID, 4)? as u32;
    let intel = component(base, id, INTELLIGENCE)?;
    peek(intel + 0x650 + tree.min(3) * 8, 8).map(|t| t as usize).filter(|t| *t > 0x10000)
}

/// A task of the class whose vtable is at `vt_rva`, in the task trees of a ped near `ped`.
fn find_task(base: usize, ped: usize, vt_rva: usize) -> Option<usize> {
    let pool = peek(base + PED_POOL, 8)? as usize;
    let storage = peek(pool, 8)? as usize;
    let elem = peek(pool + 8, 4)? as usize;
    let cap = peek(pool + 0xc, 4)? as usize;
    let class = peek(ped, 8)?;
    for i in 0..cap.min(2000) {
        let p = storage + i * elem;
        if p == ped || peek(p, 8) != Some(class) {
            continue;
        }
        for tree in 0..4 {
            let Some(t) = task_tree(base, p, tree) else { continue };
            for k in (0x20..0xa0).step_by(8) {
                let task = peek(t + k, 8).unwrap_or(0) as usize;
                if task > 0x10000 && peek(task, 8).map(|v| v as usize) == Some(base + vt_rva) {
                    return Some(task);
                }
            }
        }
    }
    None
}

/// Gives the puppet's AI what `task=` says, on the game's update. True when it was done.
fn give_task(base: usize, ped: usize) -> bool {
    let all = SwapOptions::live().task;
    let mut done = true;
    for spec in all.split(';').map(str::trim).filter(|s| !s.is_empty()) {
        done &= give_one_task(base, ped, spec);
    }
    done
}

/// Which ped (by entity id: a slot is reused by the next ped) got which `task=` (it is given
/// again when the setting changes).
static TASKED: std::sync::Mutex<Vec<(u32, String)>> = std::sync::Mutex::new(Vec::new());

/// Gives `ped` the `task=` setting once (again when it changes); on the game's update.
fn keep_tasked(base: usize, ped: usize) {
    let spec = SwapOptions::live().task;
    let id = peek(ped + ENTITY_ID, 4).unwrap_or(0) as u32;
    {
        let list = TASKED.lock().unwrap_or_else(|e| e.into_inner());
        if list.iter().any(|(p, s)| *p == id && *s == spec) {
            return;
        }
    }
    if give_task(base, ped) {
        let mut list = TASKED.lock().unwrap_or_else(|e| e.into_inner());
        list.retain(|(p, _)| *p != id);
        list.push((id, spec));
        if list.len() > 64 {
            list.remove(0);
        }
    }
}

fn give_one_task(base: usize, ped: usize, spec: &str) -> bool {
    let parts: Vec<&str> = spec.split(',').map(str::trim).collect();
    if parts.len() < 3 {
        return true;
    }
    let (Ok(tree), Ok(prio)) = (parts[1].parse::<usize>(), parts[2].parse::<u32>()) else { return true };
    let Some(t) = task_tree(base, ped, tree) else {
        tracing::info!(ped = format_args!("{ped:#x}"), "title cheats: the puppet has no task tree");
        return false;
    };
    let task = match parts[0] {
        "none" => 0usize,
        "clone" => {
            let Some(vt) = parts.get(3).and_then(|v| usize::from_str_radix(v.trim_start_matches("0x"), 16).ok()) else { return true };
            let Some(src) = find_task(base, ped, vt) else {
                tracing::info!(vt = format_args!("+{vt:#x}"), "title cheats: no task of that class near the player to copy");
                return false;
            };
            type Clone = unsafe extern "system" fn(usize) -> usize;
            // SAFETY: the task's own clone (its vtable's fifth function, `+0x49a9920` and its
            // kind: a fresh task of its class from the game's task pool), on the game's update.
            let f: Clone = unsafe { std::mem::transmute::<usize, Clone>(peek(peek(src, 8).unwrap_or(0) as usize + 0x20, 8).unwrap_or(0) as usize) };
            let c = unsafe { f(src) };
            if c == 0 {
                tracing::info!("title cheats: the task's clone gave nothing");
                return true;
            }
            c
        }
        _ => return true,
    };
    let before: Vec<String> = (0..6).map(|i| format!("{:#x}", peek(peek(t + 0x20 + i * 8, 8).unwrap_or(0) as usize, 8).map_or(0, |v| (v as usize).wrapping_sub(base)))).collect();
    type SetTask = unsafe extern "system" fn(usize, usize, u32);
    // SAFETY: the tree's own "set the task at this priority" (its vtable's +0x40, as the game's
    // player creation calls it), on the game's update.
    let set: SetTask = unsafe { std::mem::transmute::<usize, SetTask>(peek(peek(t, 8).unwrap_or(0) as usize + 0x40, 8).unwrap_or(0) as usize) };
    unsafe { set(t, task, prio) };
    let after: Vec<String> = (0..6).map(|i| format!("{:#x}", peek(peek(t + 0x20 + i * 8, 8).unwrap_or(0) as usize, 8).map_or(0, |v| (v as usize).wrapping_sub(base)))).collect();
    tracing::info!(ped = format_args!("{ped:#x}"), %spec, task = format_args!("{task:#x}"), before = %before.join(" "), after = %after.join(" "), "title cheats: the puppet's AI given a task");
    true
}


/// Keeps a go-to task in the puppet's movement tree aimed at `target`: it walks (or runs) there
/// with the game's own animation, and stands when it is there (the task ends; it is given again
/// when the target moves away).
fn follow(base: usize, ped: usize, target: [f32; 3], speed: f32, far: f32) {
    let opts = SwapOptions::live();
    if opts.goto_vt == 0 {
        return;
    }
    let Some(tree) = task_tree(base, ped, opts.goto_tree) else { return };
    let current = peek(tree + 0x20 + opts.goto_prio as usize * 8, 8).unwrap_or(0) as usize;
    let ours = current > 0x10000 && peek(current, 8).map(|v| v as usize) == Some(base + opts.goto_vt);
    if !ours {
        if far < 1.0 {
            return;
        }
        let Some(src) = find_task(base, ped, opts.goto_vt) else {
            static SAID: AtomicBool = AtomicBool::new(false);
            if !SAID.swap(true, Relaxed) {
                tracing::info!("title cheats: no go-to task near the player to copy (yet)");
            }
            return;
        };
        type Clone = unsafe extern "system" fn(usize) -> usize;
        // SAFETY: as in `give_one_task`: the task's own clone, on the game's update.
        let f: Clone = unsafe { std::mem::transmute::<usize, Clone>(peek(peek(src, 8).unwrap_or(0) as usize + 0x20, 8).unwrap_or(0) as usize) };
        let task = unsafe { f(src) };
        if task == 0 {
            return;
        }
        aim(task, target, speed, &opts);
        type SetTask = unsafe extern "system" fn(usize, usize, u32);
        // SAFETY: as in `give_one_task`: the tree's own SetTask, on the game's update.
        let set: SetTask = unsafe { std::mem::transmute::<usize, SetTask>(peek(peek(tree, 8).unwrap_or(0) as usize + 0x40, 8).unwrap_or(0) as usize) };
        unsafe { set(tree, task, opts.goto_prio) };
        tracing::info!(ped = format_args!("{ped:#x}"), task = format_args!("{task:#x}"), far, "title cheats: the puppet walks to the remote player (a go-to task)");
        return;
    }
    aim(current, target, speed, &opts);
}

/// The go-to task's target and speed.
fn aim(task: usize, target: [f32; 3], speed: f32, opts: &SwapOptions) {
    if opts.goto_set != 0 {
        static LAST: std::sync::Mutex<Option<(usize, [f32; 3])>> = std::sync::Mutex::new(None);
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        let moved = last.is_none_or(|(t, at)| t != task || ((at[0] - target[0]).powi(2) + (at[1] - target[1]).powi(2)).sqrt() > 1.0);
        if moved {
            #[repr(C, align(16))]
            struct V([f32; 4]);
            let v = V([target[0], target[1], target[2], 0.0]);
            type Set = unsafe extern "system" fn(usize, *const V);
            // SAFETY: the setter named in the settings, called as the game's task builder calls
            // it (the task, a vector), on the game's update (a debugging aid).
            unsafe { std::mem::transmute::<usize, Set>(BASE.load(Relaxed) + opts.goto_set)(task, &v) };
            *last = Some((task, target));
        }
    }
    let mbr = if speed > 4.5 { 3.0 } else if speed > 2.5 { 2.0 } else { 1.0f32 };
    for &off in &opts.goto_at {
        for (i, v) in target.iter().enumerate() {
            // SAFETY: a live go-to task of the game's (its class checked by the caller).
            unsafe { ((task + off + i * 4) as *mut f32).write_volatile(*v) };
        }
    }
    if opts.goto_mbr != 0 {
        // SAFETY: as above.
        unsafe { ((task + opts.goto_mbr) as *mut f32).write_volatile(mbr) };
    }
}

/// The ambient population's table of the peds it made (`[+0x99aad30]`, entries of 0x18 bytes at
/// `+0x440`: state byte, ped id at `+4`, request at `+8`, kind at `+0x10`), filled by
/// `+0xa7e7e0` right after each ambient spawn (state 1; 4 is a free entry). The population
/// manages the peds of this table: they wander, and are removed when it sees fit. A ped whose
/// entry is freed is no longer its own.
const POPULATION: usize = 0x99a_ad30;
const POPULATION_ENTRIES: usize = 0x440;
const POPULATION_MAX: usize = 557;

fn orphan_ped(base: usize, ped: usize) {
    if !SwapOptions::live().orphan {
        return;
    }
    let id = peek(ped + ENTITY_ID, 4).unwrap_or(0) as u32;
    let Some(mgr) = peek(base + POPULATION, 8).map(|m| m as usize).filter(|m| *m > 0x10000) else { return };
    for i in 0..POPULATION_MAX {
        let e = mgr + POPULATION_ENTRIES + i * 0x18;
        if peek(e + 4, 4).unwrap_or(0) as u32 == id && id != 0 {
            let (state, kind) = (peek(e, 1).unwrap_or(0), peek(e + 0x10, 2).unwrap_or(0));
            // SAFETY: the game's population table (its entry for this ped), the state byte as
            // `+0x535bad0` finds a free entry.
            unsafe { (e as *mut u8).write_volatile(4) };
            tracing::info!(ped = format_args!("{ped:#x}"), id, entry = i, state, kind, "title cheats: the ped taken out of the ambient population's table");
            return;
        }
    }
    let mut states = std::collections::BTreeMap::<u64, u32>::new();
    let mut sample = Vec::new();
    for i in 0..POPULATION_MAX {
        let e = mgr + POPULATION_ENTRIES + i * 0x18;
        *states.entry(peek(e, 1).unwrap_or(0xff)).or_default() += 1;
        if sample.len() < 8 && peek(e, 1).unwrap_or(4) != 4 {
            sample.push(format!("{i}:{:#x}", peek(e + 4, 4).unwrap_or(0)));
        }
    }
    tracing::info!(ped = format_args!("{ped:#x}"), id = format_args!("{id:#x}"), mgr = format_args!("{mgr:#x}"), ?states, sample = %sample.join(" "), "title cheats: the ped is not in the ambient population's table");
}

fn keep_test_ped(ped: usize) {
    let id = peek(ped + ENTITY_ID, 4).unwrap_or(0) as u32;
    TEST_PED_LIST.lock().unwrap_or_else(|e| e.into_inner()).push((ped, id));
}

/// The test peds still there: the slot still holds the entity it did (a slot of another id gives
/// 0, which the caller reads as "gone").
pub(crate) fn test_peds() -> Vec<usize> {
    let list = TEST_PED_LIST.lock().unwrap_or_else(|e| e.into_inner()).clone();
    list.into_iter().map(|(ped, id)| if peek(ped + ENTITY_ID, 4).unwrap_or(0) as u32 == id { ped } else { 0 }).collect()
}

/// Makes one ped of the player's own model about [`TEST_PED_AHEAD`] metres in front
/// of the player, with the game's own ped spawn, and reads back what came.
fn spawn_test_ped(base: usize, player: usize) -> Result<String, String> {
    if TEST_PEDS.load(Relaxed) as u32 >= TEST_PEDS_MAX {
        return Err(format!("Already made {TEST_PEDS_MAX} test peds this run (each takes a slot; restart the game for more)."));
    }
    let (pos, fwd) = player_world(player).ok_or("the player's position cannot be read")?;
    let (hash, index) = own_model(base, SwapOptions::load().model)?;
    type Ready = unsafe extern "system" fn(u32) -> u8;
    // SAFETY: the game's own check (compared at load); only read, and logged. It tests bit 3
    // of the model's flag byte (+0x84 of its info), which the game's population spawns ask
    // and a main character's model does not have (the player's own, index 4652, read
    // false on 2026-12-02): it is not "the model is loaded", so it does not stop the spawn.
    let population_flag = unsafe { game::<Ready>(base, MODEL_READY)(index & NO_MODEL) } & 1 != 0;
    let len = (fwd[0] * fwd[0] + fwd[1] * fwd[1]).sqrt().max(1e-3);
    let at = Position([pos[0] + fwd[0] / len * TEST_PED_AHEAD, pos[1] + fwd[1] / len * TEST_PED_AHEAD, pos[2], 0.0]);
    let mut req = PedRequest([0u8; 0x200]);
    let r = req.0.as_mut_ptr();
    type InitAt = unsafe extern "system" fn(*mut u8);
    // SAFETY (the calls and writes below): the game's own request initialisers
    // (compared at load) on a buffer larger than the request the game builds
    // (0x168 bytes), then the fields its player builder sets, in its order.
    unsafe {
        game::<InitAt>(base, REQUEST_INIT_54)(r.add(0x54));
        game::<InitAt>(base, REQUEST_INIT_84)(r.add(0x84));
        let w32 = |off: usize, v: u32| r.add(off).cast::<u32>().write_unaligned(v);
        let w64 = |off: usize, v: u64| r.add(off).cast::<u64>().write_unaligned(v);
        w32(0xc, 0x3f_ffff);
        w64(0xa0, 0x10_0000_0000);
        w32(0xa8, 0);
        w64(0xf8, 0);
        w32(0x104, 0);
        w32(0x10c, 0x1_ffff);
        w64(0x110, 0);
        w64(0x120, 0);
        w32(0x128, 0x1_ffff);
        for off in (0x130..0x150).step_by(8) {
            w64(off, 0);
        }
        w32(0x150, 0);
        w64(0x15c, 0x1_ffff);
        w32(0x164, 0x1_ffff);
        game::<InitAt>(base, REQUEST_INIT)(r);
        r.cast::<u16>().write_unaligned(1);
        *r.add(8) = 1;
        *r.add(9) = 0; // not the player (the game's player builder sets 2)
        // The ped's transform: rows right, forward, up and the position (what `+0xb4a300` copies
        // into the ped, +0x40 to +0x70, and cuts into a cell). The first try left the position
        // row empty, as the player builder does (it moves the player afterwards), and the game
        // put the ped at the origin, 6014 m away (2026-12-02). The ped faces the player.
        let (fx, fy) = (-fwd[0] / len, -fwd[1] / len);
        let identity: [f32; 16] =
            [fy, -fx, 0.0, 0.0, fx, fy, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, at.0[0], at.0[1], at.0[2], 0.0];
        std::ptr::copy_nonoverlapping(identity.as_ptr().cast::<u8>(), r.add(0x10), 64);
        w32(0x50, 0);
        w32(0x78, 0xffff_ffff);
        *r.add(0x60) = 1;
    }
    tracing::info!(
        hash = format_args!("{hash:#018x}"),
        model_index = index & NO_MODEL,
        population_flag,
        x = at.0[0],
        y = at.0[1],
        z = at.0[2],
        "title cheats: spawning a test ped (the game's complete ped spawn, +0x24a6520)"
    );
    let desc = prepare_descriptor(base, index & NO_MODEL);
    type Spawn = unsafe extern "system" fn(u32, *const Descriptor, *const u8) -> usize;
    // SAFETY: the game's complete ped spawn (compared at load, with the functions it calls)
    // with the arguments its own player creation passes (the model index, a position, a
    // request built as its builder does), on the game's update; the request's flag byte is 0, so
    // the ped does not become the player.
    let ped = unsafe { game::<Spawn>(base, PED_SPAWN_FULL)(index & NO_MODEL, &desc, r) };
    TEST_PEDS.fetch_add(1, Relaxed);
    if ped == 0 {
        return Err("The game's ped spawn returned no ped (it refused, or the model or the pool was not ready).".to_owned());
    }
    keep_test_ped(ped);
    dump_ped("player", player);
    dump_ped("made", ped);
    let same_class = peek(ped, 8) == peek(player, 8);
    let there = player_world(ped);
    tracing::info!(ped = format_args!("{ped:#x}"), same_class, position = ?there.map(|p| p.0), "title cheats: the game made a ped");
    Ok(match there {
        Some((p, _)) => format!(
            "The game made a ped at {ped:#x} (same class as the player: {same_class}), {:.1} m from where you stand.",
            ((p[0] - pos[0]).powi(2) + (p[1] - pos[1]).powi(2)).sqrt()
        ),
        None => format!("The game made a ped at {ped:#x} (same class as the player: {same_class}); its position could not be read back."),
    })
}

/// Logs the first 0x300 bytes of a ped, 32 bytes a line, for comparing a ped made here with the
/// player's (the made one is not drawn: the difference is what the game's own creation sets
/// after the spawn). Zero lines are left out.
pub(crate) fn dump_ped(label: &str, ped: usize) {
    for row in 0..0x300 / 32 {
        let at = row * 32;
        let words: Vec<u64> = (0..4).map(|i| peek(ped + at + i * 8, 8).unwrap_or(0)).collect();
        if words.iter().any(|w| *w != 0) {
            tracing::info!("title cheats: ped dump {label} +{at:#05x}: {:016x} {:016x} {:016x} {:016x}", words[0], words[1], words[2], words[3]);
        }
    }
    // What the ped's +0x20 and +0x28 point to (per-model data, as far as is known), 0x80 bytes.
    for field in [0x20usize, 0x28] {
        let obj = peek(ped + field, 8).unwrap_or(0) as usize;
        if obj < 0x10000 {
            continue;
        }
        for row in 0..4 {
            let at = row * 32;
            let w: Vec<u64> = (0..4).map(|i| peek(obj + at + i * 8, 8).unwrap_or(0)).collect();
            tracing::info!("title cheats: ped dump {label} [+{field:#x}]+{at:#04x}: {:016x} {:016x} {:016x} {:016x}", w[0], w[1], w[2], w[3]);
        }
    }
}

/// A real pedestrian of the game's that stands for a remote player: the player's id in the
/// session, where to keep it, and the pedestrian taken (its address and entity id; 0: none yet).
#[derive(Clone, Copy)]
struct Puppet {
    player: u8,
    /// The AI change of `task=` was made for this ped.
    tasked: usize,
    target: [f32; 3],
    /// The remote player's heading (radians, `atan2` of the forward row's y and x).
    heading: f32,
    /// The remote player's speed (m/s).
    speed: f32,
    ped: usize,
    ped_id: u32,
}

static PUPPETS: std::sync::Mutex<Vec<Puppet>> = std::sync::Mutex::new(Vec::new());
/// The remote player the next swapped spawn is for (-1: none, a SPAWN press), and when it
/// was asked.
static SWAP_FOR: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);
static SWAP_FOR_AT: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);

/// Turns `ped` to `heading` (radians, as the multiplayer mod reads it from the forward row):
/// its right and forward rows (`+0x40`, `+0x50`) written as the game keeps them, the up row and
/// the position left.
fn face_ped(ped: usize, heading: f32) {
    let (s, c) = heading.sin_cos();
    let rows: [(usize, [f32; 3]); 2] = [(0x40, [s, -c, 0.0]), (0x50, [c, s, 0.0])];
    for (off, v) in rows {
        for (i, x) in v.iter().enumerate() {
            // SAFETY: a live ped of the game's (checked by the caller this tick), its matrix rows.
            unsafe { ((ped + off + i * 4) as *mut f32).write_volatile(*x) };
        }
    }
}
static PUPPET_COUNT: AtomicUsize = AtomicUsize::new(0);
/// How near the target a pedestrian has to be to be taken for it (metres).
const PUPPET_TAKE_M: f32 = 40.0;

/// `VICTORY_MP_PUPPETS=1`, with the placement function's code checked at load (the
/// Cheats tab on, as for every cheat).
fn puppets_allowed() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_MP_PUPPETS").is_ok_and(|v| v.trim() == "1"))
        && ALLOWED.get().is_some_and(|a| a.iter().any(|(c, r)| *c == Cheat::PullPed && r.is_ok()))
}

/// The remote players to stand for (id and world position), from the multiplayer mod (about
/// every 50 ms): each gets a pedestrian of the game's, put at its position by the cheats' tick on
/// the game's update; a player no longer in the list lets its pedestrian go.
pub(crate) fn set_puppets(targets: Vec<(u8, [f32; 3], f32, f32)>) {
    if !puppets_allowed() {
        return;
    }
    let mut puppets = PUPPETS.lock().unwrap_or_else(|e| e.into_inner());
    puppets.retain(|p| targets.iter().any(|t| t.0 == p.player));
    for (player, target, heading, speed) in targets {
        match puppets.iter_mut().find(|p| p.player == player) {
            Some(p) => {
                p.target = target;
                p.heading = heading;
                p.speed = speed;
            }
            None => puppets.push(Puppet { player, target, heading, speed, ped: 0, ped_id: 0, tasked: 0 }),
        }
    }
    PUPPET_COUNT.store(puppets.len(), Relaxed);
    set_ticking(!puppets.is_empty() || GOD.load(Relaxed) || PULL_PED.load(Relaxed) != 0);
}

/// Whether a pedestrian of the game's stands for this player now.
pub(crate) fn puppet_active(player: u8) -> bool {
    PUPPET_COUNT.load(Relaxed) != 0 && PUPPETS.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|p| p.player == player && p.ped != 0)
}

fn assigned_peds() -> Vec<usize> {
    PUPPETS.lock().unwrap_or_else(|e| e.into_inner()).iter().map(|p| p.ped).filter(|p| *p != 0).collect()
}

/// The game's update puts each puppet's pedestrian at its target (every [`PULL_EVERY_MS`]); one
/// that has no pedestrian yet, or whose pedestrian the game removed or changed, takes the nearest
/// free one.
fn puppet_tick(base: usize) {
    let player = peek(base + PLAYER_PED, 8).unwrap_or(0) as usize;
    if player == 0 {
        return;
    }
    let mut mine: Vec<Puppet> = PUPPETS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if mine.is_empty() {
        return;
    }
    let class = peek(player, 8);
    for i in 0..mine.len() {
        let p = mine[i];
        let valid = p.ped != 0
            && peek(p.ped, 8) == class
            && peek(p.ped + ENTITY_ID, 4) == Some(u64::from(p.ped_id))
            && peek(p.ped + 0x28, 8).unwrap_or(0) != 0;
        if !valid {
            if p.ped != 0 {
                tracing::info!(player = p.player, "title cheats: a puppet's pedestrian was removed or changed by the game; taking another");
            }
            let opts = SwapOptions::live();
            if opts.story && victory_loader::spawn_hook::hooked() == Some(Ok(())) {
                mine[i].ped = 0;
                // One swapped spawn at a time, given 30 s to come.
                let asked = SWAP_FOR_AT.lock().unwrap_or_else(|e| e.into_inner()).is_some_and(|at| at.elapsed() < Duration::from_secs(30));
                if !asked || SWAP_FOR.load(Relaxed) < 0 {
                    SWAP_FOR.store(i32::from(p.player), Relaxed);
                    *SWAP_FOR_AT.lock().unwrap_or_else(|e| e.into_inner()) = Some(std::time::Instant::now());
                    match ask_test_spawn() {
                        Ok(_) => tracing::info!(player = p.player, "title cheats: a story character asked for, for a remote player (the game's next walker becomes it)"),
                        Err(why) => {
                            SWAP_FOR.store(-1, Relaxed);
                            tracing::info!(player = p.player, why = %why, "title cheats: no story character for a remote player");
                        }
                    }
                }
                continue;
            }
            let mut taken = assigned_peds();
            taken.extend(mine.iter().map(|m| m.ped));
            let pulled = PULL_PED.load(Relaxed);
            taken.push(pulled);
            match nearest_pedestrian(base, player, p.target, PUPPET_TAKE_M, &taken) {
                Some((ped, was)) => {
                    let id = peek(ped + ENTITY_ID, 4).unwrap_or(0) as u32;
                    tracing::info!(player = p.player, ped = format_args!("{ped:#x}"), id, was_m = was, "title cheats: a pedestrian of the game's stands for a remote player");
                    mine[i].ped = ped;
                    mine[i].ped_id = id;
                }
                None => {
                    mine[i].ped = 0;
                    continue;
                }
            }
        }
        let opts = SwapOptions::live();
        let far = player_world(mine[i].ped).map_or(f32::MAX, |(at, _)| ((at[0] - mine[i].target[0]).powi(2) + (at[1] - mine[i].target[1]).powi(2)).sqrt());
        if !opts.follow || far > opts.snap {
            put_ped(base, mine[i].ped, mine[i].target);
        }
        keep_tasked(base, mine[i].ped);
        if opts.follow {
            follow(base, mine[i].ped, mine[i].target, mine[i].speed, far);
        }
        let pokes = if mine[i].speed > 0.3 { &opts.move_poke } else { &opts.idle_poke };
        if !pokes.is_empty() {
            poke_ped(base, mine[i].ped, pokes, mine[i].speed, mine[i].heading);
        }
        if SwapOptions::live().face {
            face_ped(mine[i].ped, mine[i].heading);
        }
    }
    // What was taken goes back (the player list may have changed meanwhile).
    let mut puppets = PUPPETS.lock().unwrap_or_else(|e| e.into_inner());
    for m in mine {
        if let Some(p) = puppets.iter_mut().find(|p| p.player == m.player) {
            p.ped = m.ped;
            p.ped_id = m.ped_id;
            p.tasked = m.tasked;
        }
    }
}

/// The pedestrian being kept next to the player (its address, 0: none), its id, and when it
/// was last put back.
static PULL_PED: AtomicUsize = AtomicUsize::new(0);
static PULL_ID: AtomicU64 = AtomicU64::new(0);
static PULL_LAST: AtomicU64 = AtomicU64::new(0);
/// `ahead` metres in front of the player and `side` to its right (the facing's right, on the ground
/// plane).
fn place_by(player: usize, ahead: f32, side: f32) -> Option<[f32; 3]> {
    let (pos, fwd) = player_world(player)?;
    let len = (fwd[0] * fwd[0] + fwd[1] * fwd[1]).sqrt().max(1e-3);
    let (fx, fy) = (fwd[0] / len, fwd[1] / len);
    // Right of (fx, fy) on the ground plane, with z up: (fy, -fx).
    Some([pos[0] + fx * ahead + fy * side, pos[1] + fy * ahead - fx * side, pos[2]])
}

/// Where the pulled pedestrian is kept: the spot 4 m ahead of the player when the button was
/// pressed (not "in front of the player's face" always: a first version followed the player's
/// facing, so she swung round with his head).
static PULL_AT: std::sync::Mutex<Option<[f32; 3]>> = std::sync::Mutex::new(None);

/// The game's "put a ped here" for `ped` at the world position `at`.
fn put_ped(base: usize, ped: usize, at: [f32; 3]) {
    type Put = unsafe extern "system" fn(usize, *const Position, u8, u8, u8);
    let position = Position([at[0], at[1], at[2], 0.0]);
    // The second flag: 1 as the player creation passes it. With 0 the placement also calls
    // `+0x52ae3f0(id)` on the ped, which may reset its movement (a placed pedestrian kept
    // walking: `VICTORY_MP_PUT_FLAG=0` to try).
    let flag = SwapOptions::live().putflag;
    // SAFETY: the game's own placement (compared at load) with the arguments its player
    // creation passes (the ped, a position, 1, 1, 0), on the game's update.
    unsafe { game::<Put>(base, PUT_PED)(ped, &position, 1, flag, 0) };
}

/// The nearest ordinary pedestrian of the game's within [`PULL_RANGE_M`] of `player`: not the
/// player, of its class, with its intelligence object (`+0x28`, the ones that are drawn and
/// walk about), and an id.
fn nearest_pedestrian(base: usize, player: usize, pos: [f32; 3], range: f32, exclude: &[usize]) -> Option<(usize, f32)> {
    let pool = peek(base + PED_POOL, 8)? as usize;
    let storage = peek(pool, 8)? as usize;
    let elem = peek(pool + 8, 4)? as usize;
    let capacity = peek(pool + 0xc, 4)? as usize;
    if storage == 0 || elem == 0 || elem > 0x10000 || capacity == 0 || capacity > 100_000 {
        return None;
    }
    let class = peek(player, 8)?;
    let mut best: Option<(usize, f32)> = None;
    for i in 0..capacity {
        let p = storage + i * elem;
        if p == player || exclude.contains(&p) || peek(p, 8) != Some(class) || peek(p + 0x28, 8).unwrap_or(0) == 0 || peek(p + ENTITY_ID, 4).unwrap_or(0) == 0 {
            continue;
        }
        let Some((at, _)) = player_world(p) else { continue };
        let d = ((at[0] - pos[0]).powi(2) + (at[1] - pos[1]).powi(2) + (at[2] - pos[2]).powi(2)).sqrt();
        if d <= range && best.is_none_or(|(_, b)| d < b) {
            best = Some((p, d));
        }
    }
    best
}

/// Where the pulled pedestrian is kept: [`TEST_PED_AHEAD`] metres in front of the player.
fn pull_target(player: usize) -> Option<[f32; 3]> {
    let (pos, fwd) = player_world(player)?;
    let len = (fwd[0] * fwd[0] + fwd[1] * fwd[1]).sqrt().max(1e-3);
    Some([pos[0] + fwd[0] / len * TEST_PED_AHEAD, pos[1] + fwd[1] / len * TEST_PED_AHEAD, pos[2]])
}

/// The Cheats tab's click: take the nearest pedestrian and keep it in front of the player; pressed
/// again, let it go.
fn pull_ped(base: usize, player: usize) -> Result<String, String> {
    if PULL_PED.swap(0, Relaxed) != 0 {
        set_ticking(GOD.load(Relaxed));
        return Ok("Let go: the pedestrian is the game's again.".to_owned());
    }
    let (pos, _) = player_world(player).ok_or("the player's position cannot be read")?;
    let (ped, was) = nearest_pedestrian(base, player, pos, PULL_RANGE_M, &assigned_peds()).ok_or_else(|| format!("No ordinary pedestrian within {PULL_RANGE_M:.0} m (stand where people are)."))?;
    let target = pull_target(player).ok_or("the player's position cannot be read")?;
    let id = peek(ped + ENTITY_ID, 4).unwrap_or(0);
    tracing::info!(ped = format_args!("{ped:#x}"), id, was_m = was, x = target[0], y = target[1], z = target[2], "title cheats: moving a pedestrian next to the player (the game's placement, +0x52ae150)");
    put_ped(base, ped, target);
    *PULL_AT.lock().unwrap_or_else(|e| e.into_inner()) = Some(target);
    PULL_ID.store(id, Relaxed);
    PULL_LAST.store(millis_since_start(), Relaxed);
    PULL_PED.store(ped, Relaxed);
    set_ticking(true);
    let now = player_world(ped).map(|(p, _)| ((p[0] - target[0]).powi(2) + (p[1] - target[1]).powi(2)).sqrt());
    Ok(format!(
        "Moved the pedestrian {was:.0} m away (id {id}) to {TEST_PED_AHEAD:.0} m in front of you ({} off the target) and keeping it at that spot; press again to let go.",
        now.map_or("not read back".to_owned(), |d| format!("{d:.1} m"))
    ))
}

/// The game's update re-places the pulled pedestrian (every [`PULL_EVERY_MS`]), while it is still
/// the one that was taken: the same slot, class and id, and its intelligence object.
fn pull_tick(base: usize) {
    pull_single_tick(base);
    puppet_tick(base);
}

fn pull_single_tick(base: usize) {
    let ped = PULL_PED.load(Relaxed);
    if ped == 0 {
        return;
    }
    let player = peek(base + PLAYER_PED, 8).unwrap_or(0) as usize;
    let stop = |why: &str| {
        PULL_PED.store(0, Relaxed);
        set_ticking(GOD.load(Relaxed));
        tracing::info!(why, "title cheats: the pulled pedestrian is let go");
        feed::cheat_outcome(Cheat::PullPed, Outcome::Refused, format!("Let go: {why}"));
    };
    if player == 0 {
        return stop("no player");
    }
    let same = peek(ped, 8) == peek(player, 8)
        && peek(ped + ENTITY_ID, 4) == Some(PULL_ID.load(Relaxed))
        && peek(ped + 0x28, 8).unwrap_or(0) != 0;
    if !same {
        return stop("the game removed or changed that pedestrian");
    }
    let Some(target) = *PULL_AT.lock().unwrap_or_else(|e| e.into_inner()) else { return };
    put_ped(base, ped, target);
    keep_tasked(base, ped);
}

/// The free slots of the pool the spawner checks.
fn spawn_pool_free(base: usize) -> Option<i64> {
    let pool = peek(base + SPAWN_POOL, 8)? as usize;
    Some(peek(pool + 0xc, 4)? as u32 as i64 - peek(pool + 0x10, 4)? as u32 as i64)
}

/// Names in a model's info, if any (read only for the log: what the
/// vehicle is called is not known from the code).
fn model_strings(info: usize) -> Vec<String> {
    let Some(bytes) = (info != 0).then(|| read(info, 0x600)).flatten() else { return Vec::new() };
    let mut out = Vec::new();
    for run in bytes.split(|b| *b == 0) {
        if (3..=24).contains(&run.len()) && run.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'_') && run.iter().any(u8::is_ascii_alphabetic) {
            out.push(String::from_utf8_lossy(run).into_owned());
            if out.len() == 8 {
                break;
            }
        }
    }
    out
}

/// Spawns cheat vehicle `i` (in [`VEHICLES`]) with the game's spawner.
fn spawn_vehicle(base: usize, i: u8) -> Result<String, String> {
    let v = VEHICLES.get(usize::from(i)).ok_or("No such cheat vehicle.")?;
    if v.guarded {
        if peek(base + SPAWN_BLOCKED, 1).unwrap_or(0) != 0 {
            return Err(format!("The game's own cheat {} does nothing now (its guard byte is set); not spawned.", v.number));
        }
        let vehicle = peek(base + PLAYER_VEHICLE, 8).unwrap_or(0) as usize;
        let kind = if vehicle == 0 { None } else { peek(vehicle + VEHICLE_KIND, 1) };
        if let Some(kind) = kind.filter(|k| (12..=14).contains(k)) {
            return Err(format!("The game's own cheat {} does nothing while you are in this kind of vehicle (kind {kind}); not spawned.", v.number));
        }
    }
    type Lookup = unsafe extern "system" fn(u64, *mut u32, u8) -> usize;
    let mut index = NO_MODEL;
    // SAFETY: the model registry's lookup (compared at load), as the
    // spawner calls it; it writes the index into ours.
    let info = unsafe { game::<Lookup>(base, MODEL_LOOKUP)(v.hash, &mut index, 0) };
    if index & NO_MODEL == NO_MODEL {
        return Err(format!("The game has no model registered for cheat {}'s hash {:#018x} now; not spawned.", v.number, v.hash));
    }
    let before = spawn_pool_free(base);
    if before.is_some_and(|free| free <= 4) {
        return Err(format!("The game's pool is full ({} free; its spawner wants more than 4); not spawned.", before.unwrap_or(0)));
    }
    tracing::info!(
        cheat = v.number,
        wrapper = format_args!("+{:#x}", v.wrapper),
        hash = format_args!("{:#018x}", v.hash),
        model_index = index & NO_MODEL,
        info = format_args!("{info:#x}"),
        strings = ?model_strings(info),
        "title cheats: the cheat vehicle's model, before the spawn"
    );
    type Spawn = unsafe extern "system" fn(u64);
    // SAFETY: the game's spawner (compared at load) with the hash its own
    // cheat passes, on the game's update, with a player (checked above).
    unsafe { game::<Spawn>(base, SPAWN_VEHICLE)(v.hash) };
    let after = spawn_pool_free(base);
    let what = format!("cheat vehicle {} (model {:#018x}, index {})", v.number, v.hash, index & NO_MODEL);
    Ok(match (before, after) {
        (Some(was), Some(now)) if now < was => format!("Spawned {what} in front of you: the pool's free slots {was} -> {now}."),
        (Some(was), Some(_)) => format!(
            "Handed {what} to the game's spawner; no slot taken yet ({was} free). If nothing appears, the model was not loaded in time: click again."
        ),
        _ => format!("Handed {what} to the game's spawner (the pool could not be read back)."),
    })
}

/// A reward package that gives cash and nothing else: its id, how much,
/// and the area the cash goes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CashPackage {
    id: u32,
    amount: i64,
    area: u32,
}

/// The game's reward packages that give only cash: one output, the cash
/// item, a positive amount, no condition or modifiers on it, and no
/// inputs, removals or requirements on the package (the lists
/// `+0x1ce8d10` goes through: +0x18 outputs of 0x30 bytes, +0x28 inputs,
/// +0x38 removals, +0x48 requirements, each with a u16 count 8 bytes on).
fn cash_packages(base: usize) -> Vec<CashPackage> {
    let Some(table) = peek(base + REWARD_PACKAGES, 8).filter(|t| *t != 0) else { return Vec::new() };
    let table = table as usize;
    let (Some(entries), Some(count)) = (peek(table + 0x18, 8), peek(table + 0x20, 2)) else { return Vec::new() };
    let Some(all) = read(entries as usize, count as usize * 0x70) else { return Vec::new() };
    let u16_at = |b: &[u8], at: usize| u16::from_le_bytes([b[at], b[at + 1]]);
    let mut out = Vec::new();
    for entry in all.chunks_exact(0x70) {
        let id = u32::from_le_bytes(entry[..4].try_into().unwrap_or_default());
        let package = &entry[8..];
        if u16_at(package, 0x20) != 1 || u16_at(package, 0x30) != 0 || u16_at(package, 0x40) != 0 || u16_at(package, 0x50) != 0 {
            continue;
        }
        let outputs = u64::from_le_bytes(package[0x18..0x20].try_into().unwrap_or_default()) as usize;
        let Some(output) = (outputs != 0).then(|| read(outputs, 0x30)).flatten() else { continue };
        let word = |at: usize| u32::from_le_bytes(output[at..at + 4].try_into().unwrap_or_default());
        let amount = word(8) as i32;
        if word(0) == CASH_ITEM && amount > 0 && word(0xc) == 0 && word(0x14) == 0 {
            out.push(CashPackage { id, amount: i64::from(amount), area: word(4) });
        }
    }
    out
}

/// The package Add cash gives: the largest at most [`CASH_TARGET`], else
/// the smallest; and how many times.
fn pick_cash_package(packages: &[CashPackage]) -> Option<(CashPackage, i64)> {
    let best = packages
        .iter()
        .filter(|p| p.amount <= CASH_TARGET)
        .max_by_key(|p| (p.amount, std::cmp::Reverse(p.id)))
        .or_else(|| packages.iter().min_by_key(|p| (p.amount, p.id)))?;
    let times = ((CASH_TARGET + best.amount - 1) / best.amount).clamp(1, CASH_MAX_GRANTS);
    Some((*best, times))
}

/// `n` dollars, with thousands separators.
fn dollars(n: i64) -> String {
    let digits = n.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    format!("{}${out}", if n < 0 { "-" } else { "" })
}

/// A reward request as the game builds it (`+0x332fdd0`): the vtable, a
/// zero, the reason, a zero byte, the package, the rest zero (two empty
/// lists at +0x20 and +0x30).
#[repr(C)]
struct RewardRequest {
    vtable: usize,
    zero: u64,
    reason: u32,
    flag: u8,
    pad: [u8; 3],
    package: u32,
    rest: [u32; 9],
}

/// Adds cash with the game's reward transaction.
fn add_cash(base: usize) -> Result<String, String> {
    type Inventory = unsafe extern "system" fn() -> usize;
    type InventoryId = unsafe extern "system" fn(usize) -> u32;
    type CashIn = unsafe extern "system" fn(u32, u32) -> i64;
    type Grant = unsafe extern "system" fn(usize, *mut u32, *const RewardRequest, *mut u8);
    // SAFETY: the game's getter (compared at load), on its update.
    let inventory = unsafe { game::<Inventory>(base, PLAYER_INVENTORY)() };
    if inventory == 0 {
        return Err("The player has no inventory yet (the game's lookup gave none).".to_owned());
    }
    let id_fn = peek(inventory, 8).and_then(|vtable| peek(vtable as usize + 8, 8)).filter(|f| *f != 0).ok_or("The player's inventory cannot be read.")?;
    // SAFETY: the inventory's vtable slot 1, its id, as the game's own
    // payments call it (`+0x3d5e030`), on its update.
    let inventory_id = unsafe { std::mem::transmute::<usize, InventoryId>(id_fn as usize)(inventory) };
    let Some((package, times)) = pick_cash_package(&cash_packages(base)) else {
        return Err("No reward package of the game's gives cash only (or the table could not be read); nothing given.".to_owned());
    };
    let mut areas = CASH_AREAS.to_vec();
    if package.area != 0 && !areas.contains(&package.area) {
        areas.push(package.area);
    }
    // SAFETY: the game's cash count (compared at load) for the inventory's
    // id, as its payments read it, on its update.
    let cash = || areas.iter().map(|area| unsafe { game::<CashIn>(base, CASH_IN)(inventory_id, *area) }).sum::<i64>();
    let before = cash();
    let refused_id = peek(base + NO_TRANSACTION, 4).map(|v| v as u32);
    let request = RewardRequest {
        vtable: base + REWARD_REQUEST,
        zero: 0,
        reason: REWARD_REASON,
        flag: 0,
        pad: [0; 3],
        package: package.id,
        rest: [0; 9],
    };
    let mut taken = 0;
    for _ in 0..times {
        let mut transaction = 0u32;
        let mut flags = 0u8;
        // SAFETY: the game's grant (compared at load), with a request laid
        // out as its own (`+0x332fdd0`), on its update; it copies the
        // request and writes the transaction id into ours.
        unsafe { game::<Grant>(base, GRANT_REWARD)(inventory, &mut transaction, &request, &mut flags) };
        if Some(transaction) != refused_id {
            taken += 1;
        }
    }
    let after = cash();
    let what = format!("{taken} of {times} x the game's cash reward {:#010x} ({} each, area {:#010x})", package.id, dollars(package.amount), package.area);
    tracing::info!(
        before,
        after,
        package = format_args!("{:#010x}", package.id),
        amount = package.amount,
        times,
        taken,
        inventory_id = format_args!("{inventory_id:#x}"),
        "title cheats: cash asked of the game's reward transactions"
    );
    match (taken, after - before) {
        (0, _) => Err(format!("The game refused every transaction ({what}); cash stays {}.", dollars(before))),
        (_, 0) => Ok(format!("The game took {what}; cash reads {} still: it should show after the game's next update.", dollars(before))),
        (_, gained) => Ok(format!("Cash {} -> {} (+{}): {what}.", dollars(before), dollars(after), dollars(gained))),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_spawn_options_are_read_from_lines_and_bad_values_are_ignored() {
        let o = super::SwapOptions::parse("mode=pos
foot=0 # any
flags=drop
ahead=6.5
model=1
old=1
marker=1
req=8:22, 0x9:0,zz,0x200:1
mode=nonsense
ahead=900
model=7");
        assert_eq!((o.mode.as_str(), o.foot, o.keep_flags, o.ahead, o.model, o.old), ("pos", false, false, 6.5, 1, true));
        assert!(o.marker && !super::SwapOptions::parse("").marker);
        assert_eq!(o.req, [(8, 22), (9, 0)]);
        let d = super::SwapOptions::parse("");
        assert!(d.foot && d.keep_flags && d.ahead == 4.0 && !d.old);
        assert!(d.types.is_empty() && d.task.starts_with("none,0,5"));
    }

    use super::*;
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READWRITE, PAGE_READWRITE, VirtualAlloc, VirtualFree};

    #[test]
    fn the_checks_are_bytes() {
        for c in &CHECKS {
            assert!(!c.hex.is_empty() && c.hex.len() % 2 == 0, "{}", c.what);
            assert_eq!(bytes(c.hex).len() * 2, c.hex.len(), "{}", c.what);
        }
        for cheat in Cheat::ALL {
            for n in ALWAYS.iter().chain(needs(cheat)) {
                assert!(CHECKS.iter().any(|c| c.what == *n), "{n}");
            }
        }
        // The globals named are where the compared instructions say: the
        // next instruction plus the displacement in them.
        let target = |at: usize, disp_at: usize, next: usize| {
            let b = bytes(CHECKS.iter().find(|c| c.at == at).unwrap().hex);
            let disp = i32::from_le_bytes(b[disp_at..disp_at + 4].try_into().unwrap());
            (at + next).wrapping_add_signed(disp as isize)
        };
        // mov rax, [rip+d] at +4; mov rsi, [rip+d] at +7 of the heal cheat.
        assert_eq!(target(0x301_19a0, 7, 11), PLAYER_PED);
        assert_eq!(target(0x301_19e0, 10, 14), PLAYER_PED);
        // mov rdi, [rip+d] at the vehicle part's start.
        assert_eq!(target(0x301_1a91, 3, 7), PLAYER_VEHICLE);
        // mov eax, [rip+d] at +0xc of the queue function.
        // (The image's _tls_index, which reads 0 once the loader redirected
        // the TLS loads.)
        assert_eq!(target(RUN_IN_PHASE, 0xe, 0x12), 0x6e0_8b2c);
        // The weather step's last two stores.
        assert_eq!(target(NEXT_WEATHER, 0xe9, 0xed), WEATHER_FROM);
        assert_eq!(target(NEXT_WEATHER, 0xf8, 0xfc), WEATHER_TO);
        // lea rcx, [rip+d] at +0x26 of the clock's advance: its time.
        assert_eq!(target(ADVANCE_CLOCK, 0x29, 0x2d), CLOCK_TIME);
        // The spawner's pool and player; the guarded wrappers' globals.
        assert_eq!(target(SPAWN_VEHICLE, 0x62, 0x66), SPAWN_POOL);
        assert_eq!(target(SPAWN_VEHICLE, 0x99, 0x9d), PLAYER_PED);
        for wrapper in [0x301_1ce0, 0x301_3360] {
            // cmp byte [rip+d], 0 (one immediate byte after the displacement).
            assert_eq!(target(wrapper, 6, 0xb), SPAWN_BLOCKED);
            assert_eq!(target(wrapper, 0x10, 0x14), PLAYER_VEHICLE);
        }
        // Each wrapper passes its hash (mov rcx, imm64) and its number (mov
        // ecx, imm32), and is the one the table lists.
        for v in &VEHICLES {
            let b = bytes(CHECKS.iter().find(|c| c.at == v.wrapper).unwrap().hex);
            let at = b.windows(2).position(|w| w == [0x48, 0xb9]).unwrap() + 2;
            assert_eq!(u64::from_le_bytes(b[at..at + 8].try_into().unwrap()), v.hash, "{}", v.number);
            let at = b.windows(1).rposition(|w| w == [0xb9]).unwrap() + 1;
            assert_eq!(b[at], v.number);
            assert_eq!(v.guarded, b[4] == 0x80);
        }
        assert_eq!(VEHICLES.len(), feed::CHEAT_VEHICLES.len());
        for (v, (n, _)) in VEHICLES.iter().zip(feed::CHEAT_VEHICLES) {
            assert_eq!(v.number, n);
        }
        // The inventory getter's player; the grant's refused id; the reward
        // request's vtable (in the transaction and where the game builds
        // it) and the packages' table (there and in the package's start).
        assert_eq!(target(PLAYER_INVENTORY, 3, 7), PLAYER_PED);
        assert_eq!(target(GRANT_REWARD, 0x53, 0x57), NO_TRANSACTION);
        assert_eq!(target(0x1bd_fab0, 0x3c, 0x40), REWARD_REQUEST);
        assert_eq!(target(0x332_fe45, 0xf, 0x13), REWARD_REQUEST);
        assert_eq!(target(0x332_fe45, 3, 7), REWARD_PACKAGES);
        assert_eq!(target(0x1ce_8d10, 0x6d, 0x71), REWARD_PACKAGES);
        // The reason (mov dword [rsp+38h], imm32) and the cash item.
        let request = bytes(CHECKS.iter().find(|c| c.at == 0x332_fe45).unwrap().hex);
        assert_eq!(u32::from_le_bytes(request[0x24..0x28].try_into().unwrap()), REWARD_REASON);
        let item = bytes(CHECKS.iter().find(|c| c.at == 0x2ee_6540).unwrap().hex);
        assert_eq!(u32::from_le_bytes(item[4..8].try_into().unwrap()), CASH_ITEM);
        assert_eq!(std::mem::size_of::<RewardRequest>(), 0x40);
        assert_eq!(std::mem::offset_of!(RewardRequest, package), 0x18);
    }

    #[test]
    fn dollars_have_separators() {
        assert_eq!(dollars(0), "$0");
        assert_eq!(dollars(999), "$999");
        assert_eq!(dollars(100_000), "$100,000");
        assert_eq!(dollars(-1_234_567), "-$1,234,567");
    }

    /// Add cash gives the largest cash-only package up to the target as
    /// many times as reach it (at most 20), else the smallest once.
    #[test]
    fn the_cash_package_is_the_largest_up_to_the_target() {
        let p = |id, amount| CashPackage { id, amount, area: 0 };
        assert_eq!(pick_cash_package(&[]), None);
        assert_eq!(pick_cash_package(&[p(1, 500), p(2, 5000), p(3, 250_000)]), Some((p(2, 5000), 20)));
        assert_eq!(pick_cash_package(&[p(1, 100)]), Some((p(1, 100), 20)));
        assert_eq!(pick_cash_package(&[p(1, 30_000)]), Some((p(1, 30_000), 4)));
        assert_eq!(pick_cash_package(&[p(3, 250_000), p(4, 150_000)]), Some((p(4, 150_000), 1)));
    }

    /// Memory of our own standing in for the image: reserved as large as
    /// the offsets used, the pages written committed.
    struct Fake {
        base: usize,
    }

    impl Fake {
        fn new() -> Fake {
            // SAFETY: a reservation of our own.
            let base = unsafe { VirtualAlloc(std::ptr::null(), SPAWN_POOL + 0x1000, MEM_RESERVE, PAGE_READWRITE) } as usize;
            assert_ne!(base, 0);
            Fake { base }
        }

        fn write(&self, at: usize, bytes: &[u8]) {
            let start = (self.base + at) & !0xfff;
            let end = (self.base + at + bytes.len() + 0xfff) & !0xfff;
            // SAFETY: inside our reservation; committed, then written.
            unsafe {
                assert!(!VirtualAlloc(start as *const _, end - start, MEM_COMMIT, PAGE_EXECUTE_READWRITE).is_null());
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), (self.base + at) as *mut u8, bytes.len());
            }
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            // SAFETY: our reservation.
            unsafe { VirtualFree(self.base as *mut _, 0, MEM_RELEASE) };
        }
    }

    /// Every cheat is offered where the bytes are the expected ones; one
    /// function changed takes away the cheats that need it, saying which.
    #[test]
    fn a_cheat_is_offered_only_on_the_expected_code() {
        let fake = Fake::new();
        assert!(verify_with(fake.base, true).iter().all(|(_, a)| a.is_err()));
        for c in &CHECKS {
            fake.write(c.at, &bytes(c.hex));
        }
        assert!(verify_with(fake.base, true).iter().all(|(_, a)| a.is_ok()));
        // The experimental ped spawn is offered only when switched on.
        let off = verify_with(fake.base, false);
        let spawn = off.iter().find(|(c, _)| *c == Cheat::SpawnTestPed).unwrap();
        assert!(spawn.1.as_ref().unwrap_err().contains("VICTORY_MP_SPAWNTEST"));
        let pull = off.iter().find(|(c, _)| *c == Cheat::PullPed).unwrap();
        assert!(pull.1.as_ref().unwrap_err().contains("VICTORY_MP_SPAWNTEST"));
        assert!(off.iter().filter(|(c, _)| !matches!(c, Cheat::SpawnTestPed | Cheat::PullPed)).all(|(_, a)| a.is_ok()));
        fake.write(NEXT_WEATHER + 3, &[0x90]);
        let allowed = verify_with(fake.base, true);
        for (cheat, a) in &allowed {
            if *cheat == Cheat::NextWeather {
                assert!(a.as_ref().unwrap_err().contains("next weather"));
            } else {
                assert!(a.is_ok(), "{cheat:?}");
            }
        }
        // After the loader's TLS pass (run here on the fake image, as on the
        // title: index 12): the queue function's two TLS-array loads are
        // calls to thunks now, and every cheat is still offered.
        let n = bytes(CHECKS[0].hex).len();
        // SAFETY: committed memory of ours, written above.
        let code = unsafe { std::slice::from_raw_parts_mut((fake.base + RUN_IN_PHASE) as *mut u8, n) };
        assert_eq!(victory_loader::redirect_code(code, fake.base + RUN_IN_PHASE, 12).unwrap(), 2);
        assert_ne!(code, &bytes(CHECKS[0].hex)[..]);
        fake.write(NEXT_WEATHER + 3, &bytes(&CHECKS[17].hex[6..8]));
        assert!(verify_with(fake.base, true).iter().all(|(_, a)| a.is_ok()));
        // A byte of the patched function changed elsewhere still counts.
        fake.write(RUN_IN_PHASE + 0xc, &[0x90]);
        assert!(verify_with(fake.base, true).iter().all(|(_, a)| a.as_ref().is_err_and(|w| w.contains("task queue"))));
        fake.write(RUN_IN_PHASE, &[0x90]);
        assert!(verify_with(fake.base, true).iter().all(|(_, a)| a.as_ref().is_err_and(|w| w.contains("task queue"))));
    }

    /// The title's thread-local block is `tls[index]` (the loader's index,
    /// not the image's `_tls_index`): a thread has the game's queues when
    /// that block is initialised and its table at +0x1400 has queue 4.
    #[test]
    fn a_thread_has_the_games_queues_by_the_redirected_block() {
        let mut queues = [0usize; 8];
        let mut block = vec![0u8; 0x1408];
        let mut tls = [0usize; 16];
        block[8] = 1;
        block[0x1400..0x1408].copy_from_slice(&(queues.as_ptr() as usize).to_le_bytes());
        tls[12] = block.as_ptr() as usize;
        assert!(!block_has_queues(tls.as_ptr() as usize, 12, None));
        queues[PHASE as usize] = 0x1234;
        assert!(block_has_queues(std::hint::black_box(tls.as_ptr() as usize), 12, None));
        // Not the block at the image's own (zeroed) _tls_index.
        assert!(!block_has_queues(tls.as_ptr() as usize, 0, None));
        block[8] = 0;
        assert!(!block_has_queues(std::hint::black_box(tls.as_ptr() as usize), 12, None));
        std::hint::black_box((&mut queues, &mut tls));
    }

    /// A cheat goes to the game's queue function as a closure whose
    /// function, given the capture, makes it with the game's functions and
    /// says what it read back. On the fake image: a queue function that
    /// runs the closure at once (`mov rcx, [rdx] ; jmp [rdx+8]`), a "weather
    /// step" that writes the two weather types, a wanted level component.
    #[test]
    fn a_queued_cheat_runs_the_games_function_and_reads_back() {
        let fake = Fake::new();
        let b = fake.base;
        fake.write(RUN_IN_PHASE, &[0x48, 0x8b, 0x0a, 0xff, 0x62, 0x08]);
        // mov rax, imm64 ; mov dword [rax], 7 ; mov dword [rax+4], 8 ; ret
        let mut step = vec![0x48, 0xb8];
        step.extend(((b + WEATHER_FROM) as u64).to_le_bytes());
        step.extend([0xc7, 0x00, 7, 0, 0, 0, 0xc7, 0x40, 0x04, 8, 0, 0, 0, 0xc3]);
        fake.write(NEXT_WEATHER, &step);
        fake.write(WEATHER_FROM, &[3, 0, 0, 0, 3, 0, 0, 0]);
        BASE.store(b, Relaxed);
        queue(b, Cheat::NextWeather);
        let done = feed::last_cheat_outcome(Cheat::NextWeather);
        assert_eq!(done, Some((Outcome::Applied, "Weather types 3/3 -> 7/8 (blended from/to).".to_owned())));

        // The clock: a "move on" that writes the hour it is given (rcx) and
        // zero minutes; the hour goes through the closure's capture.
        let mut advance = vec![0x48, 0xb8];
        advance.extend(((b + CLOCK_TIME) as u64).to_le_bytes());
        advance.extend([0x89, 0x08, 0xc7, 0x40, 0x04, 0, 0, 0, 0, 0xc3]);
        fake.write(ADVANCE_CLOCK, &advance);
        fake.write(CLOCK_TIME, &[14, 0, 0, 0, 37, 0, 0, 0]);
        queue(b, Cheat::SetHour(21));
        assert_eq!(feed::last_cheat_outcome(Cheat::SetHour(0)), Some((Outcome::Applied, "Clock 14:37 -> 21:00.".to_owned())));

        // No player yet: the others say so and call nothing.
        fake.write(PLAYER_PED, &[0; 8]);
        queue(b, Cheat::ClearWanted);
        assert_eq!(feed::last_cheat_outcome(Cheat::ClearWanted).map(|d| d.0), Some(Outcome::Refused));

        // A player whose wanted level the "raise" moves from 2 to 3: the
        // component function returns a block of ours, the raise writes it.
        let mut component = vec![0u8; WANTED_LEVEL + 4];
        component[WANTED_LEVEL..].copy_from_slice(&2i32.to_le_bytes());
        let ped = vec![0u8; 0x100];
        fake.write(PLAYER_PED, &(ped.as_ptr() as u64).to_le_bytes());
        // mov rax, imm64 ; ret
        let mut of = vec![0x48, 0xb8];
        of.extend((component.as_ptr() as u64).to_le_bytes());
        of.push(0xc3);
        fake.write(WANTED_OF, &of);
        // mov rax, imm64 ; mov dword [rax + 0x5f2c], 3 ; ret
        let mut up = vec![0x48, 0xb8];
        up.extend((component.as_ptr() as u64).to_le_bytes());
        up.extend([0xc7, 0x80]);
        up.extend((WANTED_LEVEL as u32).to_le_bytes());
        up.extend([3, 0, 0, 0, 0xc3]);
        fake.write(WANTED_UP, &up);
        queue(b, Cheat::WantedUp);
        assert_eq!(feed::last_cheat_outcome(Cheat::WantedUp), Some((Outcome::Applied, "Wanted level 2 -> 3.".to_owned())));

        // A cheat vehicle: a "lookup" that writes model index 0x1234, a
        // "spawner" that takes one slot of the pool (+0x10 up by one).
        fake.write(MODEL_LOOKUP, &[0xc7, 0x02, 0x34, 0x12, 0, 0, 0x31, 0xc0, 0xc3]);
        let mut pool = vec![0u8; 0x20];
        pool[0xc] = 100;
        pool[0x10] = 10;
        fake.write(SPAWN_POOL, &(pool.as_ptr() as u64).to_le_bytes());
        let mut spawn = vec![0x48, 0xb8];
        spawn.extend((pool.as_ptr() as u64 + 0x10).to_le_bytes());
        spawn.extend([0xff, 0x00, 0xc3]);
        fake.write(SPAWN_VEHICLE, &spawn);
        queue(b, Cheat::SpawnVehicle(1));
        assert_eq!(
            feed::last_cheat_outcome(Cheat::SpawnVehicle(0)),
            Some((
                Outcome::Applied,
                "Spawned cheat vehicle 8 (model 0x3b9b283a5603d341, index 4660) in front of you: the pool's free slots 90 -> 89.".to_owned()
            ))
        );
        // A full pool: refused before the spawner.
        pool[0x10] = 97;
        queue(b, Cheat::SpawnVehicle(1));
        assert_eq!(feed::last_cheat_outcome(Cheat::SpawnVehicle(0)).map(|d| d.0), Some(Outcome::Refused));
        // SAFETY: our vector (the fake spawner was not called).
        assert_eq!(unsafe { std::ptr::read_volatile(&pool[0x10]) }, 97);

        // Cash: an inventory whose vtable slot 1 gives id 77; a "cash count"
        // that reads a value of ours for the first area; a "grant" that adds
        // 5000 to it and gives transaction id 1; two packages, one of them
        // cash only.
        let mut cash = Box::new(1000i64);
        let id_fn = 0x2000;
        fake.write(id_fn, &[0xb8, 77, 0, 0, 0, 0xc3]);
        let vtable = vec![0usize, b + id_fn];
        let inventory = vec![vtable.as_ptr() as usize];
        let mut get = vec![0x48, 0xb8];
        get.extend((inventory.as_ptr() as u64).to_le_bytes());
        get.push(0xc3);
        fake.write(PLAYER_INVENTORY, &get);
        let mut count = vec![0x31, 0xc0, 0x81, 0xfa];
        count.extend(CASH_AREAS[0].to_le_bytes());
        count.extend([0x75, 0x0d, 0x48, 0xb8]);
        count.extend((&*cash as *const i64 as u64).to_le_bytes());
        count.extend([0x48, 0x8b, 0x00, 0xc3]);
        fake.write(CASH_IN, &count);
        let mut grant = vec![0x48, 0xb8];
        grant.extend((&mut *cash as *mut i64 as u64).to_le_bytes());
        grant.extend([0x48, 0x81, 0x00]);
        grant.extend(5000u32.to_le_bytes());
        grant.extend([0xc7, 0x02, 1, 0, 0, 0, 0xc3]);
        fake.write(GRANT_REWARD, &grant);
        fake.write(NO_TRANSACTION, &[0; 4]);
        let output = |item: u32| {
            let mut o = vec![0u8; 0x30];
            o[..4].copy_from_slice(&item.to_le_bytes());
            o[4..8].copy_from_slice(&CASH_AREAS[0].to_le_bytes());
            o[8..12].copy_from_slice(&5000u32.to_le_bytes());
            o
        };
        let outputs = [output(CASH_ITEM), output(0x1234)];
        let mut entries = vec![0u8; 2 * 0x70];
        for (i, o) in outputs.iter().enumerate() {
            let e = &mut entries[i * 0x70..];
            e[..4].copy_from_slice(&(0x10 * (i as u32 + 1)).to_le_bytes());
            e[0x20..0x28].copy_from_slice(&(o.as_ptr() as u64).to_le_bytes());
            e[0x28] = 1;
        }
        let mut table = vec![0u8; 0x28];
        table[0x18..0x20].copy_from_slice(&(entries.as_ptr() as u64).to_le_bytes());
        table[0x20] = 2;
        fake.write(REWARD_PACKAGES, &(table.as_ptr() as u64).to_le_bytes());
        assert_eq!(cash_packages(b), vec![CashPackage { id: 0x10, amount: 5000, area: CASH_AREAS[0] }]);
        queue(b, Cheat::AddCash);
        assert_eq!(
            feed::last_cheat_outcome(Cheat::AddCash),
            Some((
                Outcome::Applied,
                "Cash $1,000 -> $101,000 (+$100,000): 20 of 20 x the game's cash reward 0x00000010 ($5,000 each, area 0x96f2de61).".to_owned()
            ))
        );
        // SAFETY: our box, written by the fake grant.
        assert_eq!(unsafe { std::ptr::read_volatile(&*cash) }, 101_000);
        drop((ped, component, pool, vtable, inventory, outputs, entries, table));
    }
}
