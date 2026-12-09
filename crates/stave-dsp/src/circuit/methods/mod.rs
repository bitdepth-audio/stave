//! How a circuit is solved, separate from what it is: a topology names
//! its method as a type parameter or a constructor, never in its name.
//!
//! - [`adaa`] — antiderivative anti-aliasing through a solve
//!   ([`Antialiasing`](adaa::Antialiasing)), for the DK method and the
//!   wave-digital roots;
//! - [`dk`] — the nodal DK method: any MNA-solvable
//!   [`Netlist`](crate::circuit::netlist::Netlist), discretised into a
//!   state space with its nonlinear subsystem separated
//!   (`Circuit<Dk>`);
//! - [`prewarp`] — the bilinear transform's frequency warping, and the
//!   design step that prewarps every reactance to one frequency;
//! - [`newton`] — damped Newton with device step limiting, and the
//!   settings and statistics every iterative solve shares;
//! - [`load_line`] — a device on a supply through a load, in equilibrium
//!   every sample;
//! - [`wdf`] — wave digital filters: the elements a hand-built tree is
//!   made of, and the diode pair at its root
//!   ([`PairMethod`](wdf::PairMethod));
//! - [`wright_omega`] — closed forms of the Shockley equation in the wave
//!   domain.

pub mod adaa;
pub mod dk;
pub mod load_line;
pub mod newton;
pub mod prewarp;
pub mod wdf;
pub(crate) mod woodbury;
pub mod wright_omega;
