//! Vision primitives: sub-ms frame MAD diff, region change/settle waits, rayon ZNCC icon matching,
//! and design-to-web pixel diff auditing.

pub mod annotate;
pub mod frame_diff;
pub mod pixel_diff;
pub mod template;

pub use annotate::annotate_frame;
pub use frame_diff::{compute_frame_mad, wait_region_change, wait_region_settle};
pub use pixel_diff::{pixel_diff, PixelDiffReport};
pub use template::match_template;
