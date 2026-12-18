//! The face runtime: one per open editor. It lays the tree out, bakes
//! the static layer once per pixel scale, paints the live layer over a
//! copy of it, decides when a repaint is due, and turns pointer input
//! into parameter edits. The platform's view feeds it events and blits
//! its canvas; everything here is portable and testable headless.

use std::collections::HashMap;
use std::sync::Arc;
use std::vec::Vec;

use stave_core::telemetry::TapId;
use stave_core::{Controller, Normalized};
use stave_raster::{Canvas, TextPainter};
use stave_ui::layout::Rect;
use stave_ui::scene::{Pt, Scene};
use stave_ui::{Fonts, Kind, Layout};

use crate::material::Shadows;
use crate::menu::Menu;
use crate::part::{
    sprite_key, step_of, step_value, Bake, Bind, FaceNode, Focus, Frame, Gesture, Grab, Part,
    PartId, Reads, Sprites, STEP_KEY,
};
use crate::theme::Theme;
use stave_core::ParamId;

/// Default repaint rate cap (Hz) for live meter, tap and animation
/// updates when no parameter or pointer state is changing.
pub const DEFAULT_LIVE_HZ: f64 = 30.0;

/// A plugin's face: a theme and a part tree.
#[derive(Clone)]
pub struct Face {
    pub theme: Theme,
    pub root: FaceNode,
    /// Maximum repaint rate (Hz) for meter, scope and animation updates
    /// when no control or parameter changed (default [`DEFAULT_LIVE_HZ`]).
    pub live_hz: f64,
}

impl Face {
    pub fn new(theme: Theme, root: FaceNode) -> Self {
        Face {
            theme,
            root,
            live_hz: DEFAULT_LIVE_HZ,
        }
    }

    /// Set the repaint rate cap (Hz) for meter, scope and animation
    /// damage (default [`DEFAULT_LIVE_HZ`], 30 Hz). Direct pointer, key
    /// and parameter changes always paint on the next display vsync.
    pub fn with_live_hz(mut self, hz: f64) -> Self {
        self.live_hz = if hz.is_nan() {
            DEFAULT_LIVE_HZ
        } else {
            hz.max(0.0)
        };
        self
    }
}

/// Keyboard modifiers that change a gesture.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Mods {
    /// Fine adjustment (Shift).
    pub fine: bool,
    /// Reset to default (Option/Alt-click, as well as double-click).
    pub reset: bool,
}

/// A key a face responds to while one of its controls has keyboard
/// focus (the last control pressed). Arrows nudge like the wheel, Home
/// and End go to the ends of the range, Escape cancels a drag (restoring
/// the value it started from) or lets go of the focus. While a dropdown
/// is open it owns Up, Down, Home and End (choosing rows) and Escape
/// closes it; closed, a focused dropdown's control steps as any does.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    Escape,
}

/// One condition a part's visibility depends on: a page of a page set
/// (`pages`, `on_page`) or a step of a stepped parameter (`on_step`).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum Visibility {
    Page { key: u32, page: u32 },
    Step { param: ParamId, step: u32 },
}

/// One shown part's picture, in paint order: what tests and tools read
/// to find a readout's text or check what draws on top.
#[derive(Clone, Debug, PartialEq)]
pub struct Layer {
    pub id: Option<PartId>,
    pub rect: Rect,
    pub scene: Scene,
}

/// The pointer shape the platform view should show.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Cursor {
    Arrow,
    /// Over a draggable control.
    Grab,
    /// While dragging.
    Grabbing,
    /// Over a clickable control.
    Point,
}

struct Item {
    part: Arc<dyn Part>,
    rect: Rect,
    /// Visibility conditions inherited from the tree: shown only while
    /// every (page set, page) — or (stepped param, step) — holds.
    when: Vec<(u32, u16)>,
    /// What `paint` reads, asked once.
    reads: Reads,
    /// Its node's id, else the part's own.
    id: Option<PartId>,
}

/// What the pointer is on: a part and the gesture a grab there makes.
#[derive(Clone, Debug, PartialEq)]
struct Target {
    item: usize,
    gesture: Gesture,
}

struct Drag {
    target: Target,
    from: Pt,
    /// The value(s) at the grab, re-anchored when Shift toggles.
    start: f64,
    fine: bool,
    moved: bool,
}

pub struct Runtime {
    face: Face,
    size: (f64, f64),
    items: Vec<Item>,
    /// Every tap any part reads, deduplicated once.
    watch_taps: Vec<TapId>,
    /// The stepped params some part's visibility follows (`on_step`).
    step_keys: Vec<u32>,
    baked: Option<(u64, Canvas)>,
    sprites: Sprites,
    drag: Option<Drag>,
    hover: Option<Target>,
    /// Keyboard focus: the control last pressed.
    focus: Option<Target>,
    /// What the whole picture depends on beyond its parts (the pointer,
    /// pages, preset, menu), as bits at the last render.
    memo: Option<[u64; 6]>,
    /// Each part's own dependencies at the last render, as bits: its
    /// reads, its focus, and the time while it animates. Part `i`'s are
    /// `item_memo[item_slots[i].0..][..item_slots[i].1]`.
    item_memo: Vec<u64>,
    item_slots: Vec<(usize, usize)>,
    /// Whether each part painted anything live when last painted: a part
    /// whose picture is all in the static layer (a panel, a plate) never
    /// needs repainting when a patch over it is restored.
    live: Vec<bool>,
    /// The scale and pixel size of the canvas the last
    /// [`update`](Self::update) painted whole, if no `render` (into any
    /// canvas) came since: the next `update` may then paint only what
    /// changed.
    presented: Option<(u64, usize, usize)>,
    /// Timestamp (`time`, seconds) at which live tap/animation damage
    /// was last painted, pacing meters and scopes to `face.live_hz`.
    last_live_at: Option<f64>,
    scene_scratch: Scene,
    order_scratch: Vec<usize>,
    pages: HashMap<u32, u32>,
    /// The open dropdown, if any.
    menu: Option<Menu>,
    /// A file request a click made, waiting for the view to show its
    /// dialog ([`take_open`](Self::take_open)).
    open: Option<crate::part::OpenFile>,
}

fn flatten(node: &FaceNode, layout: &Layout, when: &[(u32, u16)], out: &mut Vec<Item>) {
    let mut when = when.to_vec();
    if let Some(w) = node.when {
        when.push(w);
    }
    if let Kind::Widget(part) = &node.kind {
        out.push(Item {
            part: part.clone(),
            rect: layout.rect,
            when: when.clone(),
            reads: part.reads(),
            id: node.id.map(PartId::Name).or_else(|| part.id()),
        });
    }
    for (child, cl) in node.children.iter().zip(&layout.children) {
        flatten(child, cl, &when, out);
    }
}

/// Every part's natural size, keyed by the part.
fn measure_parts(
    node: &FaceNode,
    theme: &Theme,
    fonts: &dyn Fonts,
    out: &mut HashMap<*const (), (f64, f64)>,
) {
    if let Kind::Widget(part) = &node.kind {
        out.entry(Arc::as_ptr(part).cast::<()>())
            .or_insert_with(|| part.size(theme, fonts));
    }
    for child in &node.children {
        measure_parts(child, theme, fonts, out);
    }
}

impl Runtime {
    /// The runtime for `face`, laid out with text measured in `fonts`
    /// (the platform's, the same the face's text is painted in).
    pub fn new(face: Face, fonts: &dyn Fonts) -> Self {
        // Each part is measured once, up front (the solver asks many times).
        let mut sizes: HashMap<*const (), (f64, f64)> = HashMap::new();
        measure_parts(&face.root, &face.theme, fonts, &mut sizes);
        let measure = |part: &Arc<dyn Part>| {
            sizes
                .get(&Arc::as_ptr(part).cast::<()>())
                .copied()
                .unwrap_or((0.0, 0.0))
        };
        // A face is as big as its content: measure with no space to
        // spare (fills and spacers take nothing), then lay out at that
        // size so they share whatever the widest row left over.
        let natural = stave_ui::solve(&face.root, (0.0, 0.0), &measure).rect;
        let size = (natural.w.ceil(), natural.h.ceil());
        let layout = stave_ui::solve(&face.root, size, &measure);
        let mut items = Vec::new();
        flatten(&face.root, &layout, &[], &mut items);
        let mut watch_taps: Vec<TapId> = Vec::new();
        for id in items.iter().flat_map(|it| it.reads.taps.iter().copied()) {
            if !watch_taps.contains(&id) {
                watch_taps.push(id);
            }
        }
        let mut item_slots = Vec::with_capacity(items.len());
        let mut slot_start = 0;
        for it in &items {
            let len = it.reads.params.len() + it.reads.taps.len() + ITEM_STATE_SLOTS;
            item_slots.push((slot_start, len));
            slot_start += len;
        }
        let mut step_keys: Vec<u32> = items
            .iter()
            .flat_map(|it| &it.when)
            .map(|&(k, _)| k)
            .filter(|&k| k >= STEP_KEY)
            .collect();
        step_keys.sort_unstable();
        step_keys.dedup();
        let n_items = item_slots.len();
        Runtime {
            face,
            size,
            items,
            watch_taps,
            step_keys,
            baked: None,
            sprites: Sprites::default(),
            drag: None,
            hover: None,
            focus: None,
            memo: None,
            item_memo: Vec::with_capacity(slot_start),
            live: vec![true; n_items],
            item_slots,
            presented: None,
            last_live_at: None,
            scene_scratch: Scene::new(),
            order_scratch: Vec::with_capacity(n_items),
            pages: HashMap::new(),
            menu: None,
            open: None,
        }
    }

    /// Configured repaint rate cap (Hz) for meter, tap and animation damage.
    pub fn live_hz(&self) -> f64 {
        self.face.live_hz
    }

    /// Every part's solved rect, in paint order (for tests and tools).
    pub fn rects(&self) -> Vec<Rect> {
        self.items.iter().map(|it| it.rect).collect()
    }

    /// The face's natural size in points.
    pub fn size(&self) -> (f64, f64) {
        self.size
    }

    pub fn theme(&self) -> &Theme {
        &self.face.theme
    }

    /// Every tap any part reads.
    pub fn taps(&self) -> Vec<TapId> {
        self.watch_taps.clone()
    }

    /// Every part's id (if it has one) and rect, in paint order.
    pub fn parts(&self) -> Vec<(Option<PartId>, Rect)> {
        self.items.iter().map(|it| (it.id, it.rect)).collect()
    }

    /// The rect of the first part named `id`.
    pub fn rect(&self, id: PartId) -> Option<Rect> {
        self.items
            .iter()
            .find(|it| it.id == Some(id))
            .map(|it| it.rect)
    }

    /// The part `name` names: a node id, or a part's role name, or the
    /// name of the parameter a part is bound to (any case).
    pub fn find(&self, controller: &dyn Controller, name: &str) -> Option<PartId> {
        self.items
            .iter()
            .filter_map(|it| it.id)
            .find(|&id| match id {
                PartId::Name(n) => n.eq_ignore_ascii_case(name),
                PartId::Param(p) => controller
                    .param(p)
                    .is_some_and(|p| p.meta().name.eq_ignore_ascii_case(name)),
            })
    }

    /// The grabs of the part named `id`, as it shows now.
    pub fn grabs(&self, controller: &dyn Controller, id: PartId) -> Vec<Grab> {
        let mut out = Vec::new();
        for (i, it) in self.items.iter().enumerate() {
            if it.id == Some(id) && self.shown(i, controller) {
                it.part
                    .grabs(it.rect, &self.frame(i, controller, 1.0, 0.0), &mut out);
            }
        }
        out
    }

    /// What a press at `p` grabs: the part (by id, if it has one) and the
    /// gesture.
    pub fn grab_at(&self, controller: &dyn Controller, p: Pt) -> Option<(Option<PartId>, Gesture)> {
        self.hit(controller, p)
            .map(|t| (self.items[t.item].id, t.gesture))
    }

    /// The part (by id, if it has one) and gesture under the pointer.
    pub fn hovered(&self) -> Option<(Option<PartId>, Gesture)> {
        self.hover
            .as_ref()
            .map(|t| (self.items[t.item].id, t.gesture.clone()))
    }

    /// The part and gesture being dragged (or held, for a momentary).
    pub fn dragging(&self) -> Option<(Option<PartId>, Gesture)> {
        self.drag
            .as_ref()
            .map(|d| (self.items[d.target.item].id, d.target.gesture.clone()))
    }

    /// The part and gesture with keyboard focus.
    pub fn focused(&self) -> Option<(Option<PartId>, Gesture)> {
        self.focus
            .as_ref()
            .map(|t| (self.items[t.item].id, t.gesture.clone()))
    }

    /// Every shown part's id and rect, in paint order.
    pub fn visible(&self, controller: &dyn Controller) -> Vec<(Option<PartId>, Rect)> {
        (0..self.items.len())
            .filter(|&i| self.shown(i, controller))
            .map(|i| (self.items[i].id, self.items[i].rect))
            .collect()
    }

    /// Every grab of every shown part, topmost last, with its part.
    pub fn all_grabs(&self, controller: &dyn Controller) -> Vec<(Option<PartId>, Rect, Grab)> {
        let mut out = Vec::new();
        let mut grabs = Vec::new();
        for (i, it) in self.items.iter().enumerate() {
            if self.shown(i, controller) {
                grabs.clear();
                it.part
                    .grabs(it.rect, &self.frame(i, controller, 1.0, 0.0), &mut grabs);
                out.extend(grabs.drain(..).map(|g| (it.id, it.rect, g)));
            }
        }
        out
    }

    /// Every distinct set of conditions some part shows under: putting
    /// the face in each (with [`show`](Self::show)) shows every part.
    /// The first is always the empty set (what shows unconditionally).
    pub fn states(&self) -> Vec<Vec<Visibility>> {
        let mut out: Vec<Vec<Visibility>> = vec![Vec::new()];
        for it in &self.items {
            let state: Vec<Visibility> = it
                .when
                .iter()
                .map(|&(k, v)| {
                    if k >= STEP_KEY {
                        Visibility::Step {
                            param: ParamId(k & !STEP_KEY),
                            step: u32::from(v),
                        }
                    } else {
                        Visibility::Page {
                            key: k,
                            page: u32::from(v),
                        }
                    }
                })
                .collect();
            if !out.contains(&state) {
                out.push(state);
            }
        }
        out
    }

    /// Put the face in `state`: flip its pages, and step its stepped
    /// parameters (each an edit through the controller, bracketed).
    pub fn show(&mut self, controller: &dyn Controller, state: &[Visibility]) {
        for v in state {
            match *v {
                Visibility::Page { key, page } => {
                    self.pages.insert(key, page);
                }
                Visibility::Step { param, step } => {
                    let n = controller.steps(param);
                    controller.begin(param);
                    controller.set(param, Normalized::new(step_value(step, n)));
                    controller.end(param);
                }
            }
        }
    }

    /// The live picture of every shown part, in the order it paints (the
    /// part under the pointer last, so its readout is on top).
    pub fn layers(&self, controller: &dyn Controller, time: f64) -> Vec<Layer> {
        self.paint_order(controller)
            .into_iter()
            .map(|i| {
                let it = &self.items[i];
                let mut scene = Scene::new();
                it.part
                    .paint(it.rect, &self.frame(i, controller, 1.0, time), &mut scene);
                Layer {
                    id: it.id,
                    rect: it.rect,
                    scene,
                }
            })
            .collect()
    }

    /// The static picture of every shown part (its bake at `scale` px/pt,
    /// images and all), in paint order. Vector and text ops are in points
    /// whatever the scale; a small scale makes the images cheap when only
    /// the geometry and text matter.
    pub fn static_layers(&self, controller: &dyn Controller, scale: f64) -> Vec<Layer> {
        let shadows = self.shadows(controller);
        (0..self.items.len())
            .filter(|&i| self.shown(i, controller))
            .map(|i| {
                let it = &self.items[i];
                let mut scene = Scene::new();
                it.part.bake(
                    it.rect,
                    &mut Bake {
                        theme: &self.face.theme,
                        scale,
                        face: self.size,
                        shadows: &shadows,
                        controller,
                        scene: &mut scene,
                    },
                );
                Layer {
                    id: it.id,
                    rect: it.rect,
                    scene,
                }
            })
            .collect()
    }

    /// The shown items in live paint order: tree order, with the part
    /// being dragged (else the one under the pointer) last, so whatever
    /// it shows while touched — a value readout — is never covered.
    fn paint_order(&self, controller: &dyn Controller) -> Vec<usize> {
        let mut order = Vec::with_capacity(self.items.len());
        self.paint_order_into(controller, &mut order);
        order
    }

    fn paint_order_into(&self, controller: &dyn Controller, order: &mut Vec<usize>) {
        order.clear();
        let top = self
            .drag
            .as_ref()
            .map(|d| d.target.item)
            .or(self.hover.as_ref().map(|t| t.item));
        for i in 0..self.items.len() {
            if Some(i) != top && self.shown(i, controller) {
                order.push(i);
            }
        }
        if let Some(i) = top {
            if self.shown(i, controller) {
                order.push(i);
            }
        }
    }

    /// Every grab's gesture, on every page (for binding checks).
    pub fn gestures(&self, controller: &dyn Controller) -> Vec<Gesture> {
        let mut out = Vec::new();
        for (i, it) in self.items.iter().enumerate() {
            it.part
                .grabs(it.rect, &self.frame(i, controller, 1.0, 0.0), &mut out);
        }
        out.into_iter().map(|g| g.gesture).collect()
    }

    /// Every parameter the face moves or reads.
    pub fn binds(&self, controller: &dyn Controller) -> Vec<Bind> {
        let mut v: Vec<Bind> = self
            .gestures(controller)
            .iter()
            .flat_map(Gesture::binds)
            .collect();
        v.extend(
            self.items
                .iter()
                .flat_map(|it| it.reads.params.iter().copied()),
        );
        v.sort_unstable_by_key(|b| b.id.0);
        v.dedup_by_key(|b| b.id);
        v
    }

    /// The frame part `i` paints and is grabbed with.
    fn frame<'a>(
        &'a self,
        i: usize,
        controller: &'a dyn Controller,
        scale: f64,
        time: f64,
    ) -> Frame<'a> {
        Frame {
            theme: &self.face.theme,
            controller,
            scale,
            time,
            focus: self.focus(i),
            sprites: &self.sprites,
            pages: &self.pages,
            binds: &self.items[i].reads.params,
        }
    }

    /// The step a visibility key's stepped param is on.
    fn step(controller: &dyn Controller, key: u32) -> u32 {
        let id = ParamId(key & !STEP_KEY);
        step_of(controller.normalized(id), controller.steps(id))
    }

    fn shown(&self, item: usize, controller: &dyn Controller) -> bool {
        self.items[item].when.iter().all(|&(k, p)| {
            let at = if k >= STEP_KEY {
                Self::step(controller, k)
            } else {
                self.page(k)
            };
            at == u32::from(p)
        })
    }

    /// The open dropdown's rows, top to bottom (empty when none is open):
    /// for drivers and tests to aim at.
    pub fn menu_rows(&self, controller: &dyn Controller) -> Vec<Rect> {
        self.menu.as_ref().map_or_else(Vec::new, |m| {
            m.rows(controller, &self.face.theme, self.size)
        })
    }

    /// The page shown for page set `key`.
    pub fn page(&self, key: u32) -> u32 {
        self.pages.get(&key).copied().unwrap_or(0)
    }

    /// Which pages and steps show: the static layer is baked per value.
    fn page_key(&self, controller: &dyn Controller) -> u64 {
        if self.pages.is_empty() && self.step_keys.is_empty() {
            return 0;
        }
        let mut v: Vec<(u32, u32)> = self.pages.iter().map(|(k, p)| (*k, *p)).collect();
        v.sort_unstable();
        v.extend(
            self.step_keys
                .iter()
                .map(|&k| (k, Self::step(controller, k))),
        );
        sprite_key(v)
    }

    fn focus(&self, item: usize) -> Focus {
        Focus {
            hover: self.hover.as_ref().is_some_and(|t| t.item == item),
            active: self.drag.as_ref().is_some_and(|d| d.target.item == item),
        }
    }

    fn shadows(&self, controller: &dyn Controller) -> Shadows {
        let mut occ = Vec::new();
        for (i, it) in self.items.iter().enumerate() {
            if self.shown(i, controller) {
                it.part.occluders(it.rect, &self.face.theme, &mut occ);
            }
        }
        Shadows::new(self.size.0, self.size.1, &occ)
    }

    fn bake(&self, controller: &dyn Controller, scale: f64, text: &mut dyn TextPainter) -> Canvas {
        let shadows = self.shadows(controller);
        let mut scene = Scene::new();
        for (_, it) in self
            .items
            .iter()
            .enumerate()
            .filter(|(i, _)| self.shown(*i, controller))
        {
            it.part.bake(
                it.rect,
                &mut Bake {
                    theme: &self.face.theme,
                    scale,
                    face: self.size,
                    shadows: &shadows,
                    controller,
                    scene: &mut scene,
                },
            );
        }
        let mut canvas = Canvas::new(
            (self.size.0 * scale).round() as usize,
            (self.size.1 * scale).round() as usize,
        );
        stave_raster::render(&scene, scale, &mut canvas, text);
        canvas
    }

    fn ensure_baked(
        &mut self,
        controller: &dyn Controller,
        scale: f64,
        text: &mut dyn TextPainter,
    ) {
        let key = scale.to_bits() ^ self.page_key(controller).rotate_left(17);
        if self.baked.as_ref().is_none_or(|(k, _)| *k != key) {
            let c = self.bake(controller, scale, text);
            self.baked = Some((key, c));
        }
    }

    /// Paint the whole face at `scale` px/pt into `out`.
    pub fn render(
        &mut self,
        controller: &dyn Controller,
        scale: f64,
        time: f64,
        out: &mut Canvas,
        text: &mut dyn TextPainter,
    ) {
        self.ensure_baked(controller, scale, text);
        let base = &self.baked.as_ref().expect("baked above").1;
        out.copy_from(base);
        let mut scene = core::mem::take(&mut self.scene_scratch);
        scene.ops.clear();
        let mut order = core::mem::take(&mut self.order_scratch);
        self.paint_order_into(controller, &mut order);
        for &i in &order {
            let before = scene.ops.len();
            self.items[i].part.paint(
                self.items[i].rect,
                &self.frame(i, controller, scale, time),
                &mut scene,
            );
            self.live[i] = scene.ops.len() > before;
        }
        self.order_scratch = order;
        if let Some(m) = &self.menu {
            m.paint(controller, &self.face.theme, self.size, &mut scene);
        }
        stave_raster::render(&scene, scale, out, text);
        self.scene_scratch = scene;
        self.memo = Some(self.observe(controller));
        self.observe_items_into(controller, time);
        self.last_live_at = Some(time);
        // Only a canvas `update` keeps is known to hold this picture.
        self.presented = None;
    }

    /// Bring `out` up to date at `scale` px/pt, where `out` holds what the
    /// last [`render`](Self::render) or `update` into it left: only the
    /// parts whose picture changed are painted again, over their patch of
    /// the static layer (a moving screen costs its own pixels, not the
    /// window's), and nothing at all when nothing changed. Anything that
    /// is not one part's (the pointer, a page, a menu, the preset, the
    /// scale, a canvas of another size) paints the whole face. Returns
    /// what it painted, in points.
    pub fn update(
        &mut self,
        controller: &dyn Controller,
        scale: f64,
        time: f64,
        out: &mut Canvas,
        text: &mut dyn TextPainter,
    ) -> Damage {
        let fresh = self.baked.as_ref().is_some_and(|(k, _)| {
            *k == scale.to_bits() ^ self.page_key(controller).rotate_left(17)
        }) && self.presented == Some((scale.to_bits(), out.w(), out.h()));
        let live_due = self.live_due(time);
        let damage = if fresh {
            self.damage(controller, time)
        } else {
            Damage::Full
        };
        match &damage {
            Damage::None => {}
            Damage::Full => {
                self.render(controller, scale, time, out, text);
                self.presented = Some((scale.to_bits(), out.w(), out.h()));
            }
            Damage::Parts(regions) => {
                let base = &self.baked.as_ref().expect("fresh: baked").1;
                for region in regions {
                    restore(out, base, *region, scale);
                }
                let mut scene = core::mem::take(&mut self.scene_scratch);
                scene.ops.clear();
                let mut order = core::mem::take(&mut self.order_scratch);
                self.paint_order_into(controller, &mut order);
                let mut painted_live = false;
                for &i in &order {
                    let it = &self.items[i];
                    if regions.iter().any(|region| intersects(*region, it.rect)) {
                        let (_, live_changed) = self.item_changes(i, controller, time);
                        painted_live |= live_changed;
                        let before = scene.ops.len();
                        it.part
                            .paint(it.rect, &self.frame(i, controller, scale, time), &mut scene);
                        self.live[i] = scene.ops.len() > before;
                        self.record_item_memo(i, controller, time);
                    }
                }
                self.order_scratch = order;
                stave_raster::render(&scene, scale, out, text);
                self.scene_scratch = scene;
                if live_due && painted_live {
                    self.last_live_at = Some(time);
                }
            }
        }
        damage
    }

    /// True when enough time has elapsed since the last live meter/scope
    /// paint to allow another live-only update under `face.live_hz`.
    fn live_due(&self, time: f64) -> bool {
        let hz = self.face.live_hz;
        if hz <= 0.0 {
            return false;
        }
        if !hz.is_finite() {
            return true;
        }
        let period = 1.0 / hz;
        // 0.9 * period keeps 30 Hz phase-aligned to every 2nd vsync on a
        // 60 Hz display and every 4th vsync on a 120 Hz ProMotion display.
        self.last_live_at
            .is_none_or(|last| time < last || (time - last) >= 0.9 * period)
    }

    /// What has changed since the last render: nothing, some parts (the
    /// patches an [`update`](Self::update) would repaint, in points), or
    /// the whole face. A view invalidates what this returns.
    ///
    /// Direct parameter, focus and pointer changes report immediately;
    /// tap-only and `animating()`-only changes are paced to
    /// [`Face::live_hz`] (default 30 Hz).
    pub fn damage(&self, controller: &dyn Controller, time: f64) -> Damage {
        let expected_len = self
            .item_slots
            .last()
            .map_or(0, |&(start, len)| start + len);
        if self.baked.is_none()
            || self.menu.is_some()
            || self.memo != Some(self.observe(controller))
            || self.item_memo.len() != expected_len
        {
            return Damage::Full;
        }
        let live_due = self.live_due(time);
        let hovered = self.hover.as_ref().map(|t| t.item);
        let patch = |i: usize| {
            let margin = if Some(i) == hovered {
                HOVER_MARGIN
            } else {
                PAINT_MARGIN
            };
            grow(self.items[i].rect, margin)
        };
        // Fast stack bitset for up to 256 items (every shipped plugin has
        // well under 256 items), falling back to a Vec only on huge trees.
        let mut mask = [0u64; 4];
        let mut big_joined = if self.items.len() > 256 {
            vec![false; self.items.len()]
        } else {
            Vec::new()
        };
        let is_joined = |i: usize, mask: &[u64; 4], big: &[bool]| -> bool {
            if i < 256 {
                (mask[i / 64] >> (i % 64)) & 1 != 0
            } else {
                big[i]
            }
        };
        let mark_joined = |i: usize, mask: &mut [u64; 4], big: &mut [bool]| {
            if i < 256 {
                mask[i / 64] |= 1u64 << (i % 64);
            } else {
                big[i] = true;
            }
        };
        let mut regions: Vec<Rect> = Vec::new();
        for i in 0..self.items.len() {
            let (immediate, live) = self.item_changes(i, controller, time);
            if immediate || (live && live_due) {
                mark_joined(i, &mut mask, &mut big_joined);
                regions.push(patch(i));
            }
        }
        if regions.is_empty() {
            return Damage::None;
        }
        // Every shown live part a patch touches joins it (its own patch is
        // restored and it repaints whole), until no patch touches a part
        // left out.
        loop {
            let mut grew = false;
            for i in 0..self.items.len() {
                if !is_joined(i, &mask, &big_joined)
                    && self.live[i]
                    && self.shown(i, controller)
                    && regions.iter().any(|r| intersects(*r, patch(i)))
                {
                    mark_joined(i, &mut mask, &mut big_joined);
                    regions.push(patch(i));
                    grew = true;
                }
            }
            grew |= merge_overlapping(&mut regions);
            if !grew {
                break;
            }
        }
        let face = Rect {
            x: 0.0,
            y: 0.0,
            w: self.size.0,
            h: self.size.1,
        };
        Damage::Parts(
            regions
                .into_iter()
                .filter_map(|r| clip_to(r, face))
                .collect(),
        )
    }

    /// What the whole picture depends on beyond any one part, as bits.
    fn observe(&self, controller: &dyn Controller) -> [u64; 6] {
        [
            self.hover.as_ref().map_or(u64::MAX, |t| {
                (t.item as u64) << 32 | gesture_key(&t.gesture)
            }),
            self.page_key(controller),
            controller.preset().map_or(u64::MAX, |p| p as u64),
            self.drag
                .as_ref()
                .map_or(u64::MAX, |d| d.target.item as u64),
            self.focus.as_ref().map_or(u64::MAX, |t| t.item as u64),
            self.menu
                .as_ref()
                .map_or(u64::MAX, |m| m.hover.map_or(u64::MAX - 1, |h| h as u64)),
        ]
    }

    /// Compare item `i`'s current dependencies against `self.item_memo`
    /// without allocating: `(immediate_changed, live_changed)`.
    fn item_changes(&self, i: usize, controller: &dyn Controller, time: f64) -> (bool, bool) {
        let (start, _) = self.item_slots[i];
        let it = &self.items[i];
        let mut at = start;
        let mut immediate = false;
        for b in &it.reads.params {
            if self.item_memo[at] != controller.normalized(b.id).to_bits() {
                immediate = true;
            }
            at += 1;
        }
        let mut live = false;
        for &id in &it.reads.taps {
            if self.item_memo[at] != controller.tap(id).to_bits() {
                live = true;
            }
            at += 1;
        }
        let focus = self.focus(i);
        let focus_bits = u64::from(focus.hover) | u64::from(focus.active) << 1;
        if self.item_memo[at] != focus_bits {
            immediate = true;
        }
        at += 1;
        let animating =
            self.shown(i, controller) && it.part.animating(&self.frame(i, controller, 1.0, time));
        let anim_bits = if animating { time.to_bits() } else { u64::MAX };
        if self.item_memo[at] != anim_bits {
            live = true;
        }
        (immediate, live)
    }

    /// Write item `i`'s current dependencies into its `item_memo` slice.
    fn record_item_memo(&mut self, i: usize, controller: &dyn Controller, time: f64) {
        let (start, _) = self.item_slots[i];
        let focus = self.focus(i);
        let focus_bits = u64::from(focus.hover) | u64::from(focus.active) << 1;
        let animating = self.shown(i, controller)
            && self.items[i]
                .part
                .animating(&self.frame(i, controller, 1.0, time));
        let anim_bits = if animating { time.to_bits() } else { u64::MAX };
        let it = &self.items[i];
        let mut at = start;
        for b in &it.reads.params {
            self.item_memo[at] = controller.normalized(b.id).to_bits();
            at += 1;
        }
        for &id in &it.reads.taps {
            self.item_memo[at] = controller.tap(id).to_bits();
            at += 1;
        }
        self.item_memo[at] = focus_bits;
        self.item_memo[at + 1] = anim_bits;
    }

    /// Fill `self.item_memo` for every item in `item_slots` order.
    fn observe_items_into(&mut self, controller: &dyn Controller, time: f64) {
        let total = self
            .item_slots
            .last()
            .map_or(0, |&(start, len)| start + len);
        self.item_memo.resize(total, 0);
        for i in 0..self.items.len() {
            self.record_item_memo(i, controller, time);
        }
    }

    /// True when something the face shows has changed since the last
    /// `render` (a value, a tap, the pointer, or an animation).
    pub fn needs_paint(&self, controller: &dyn Controller, time: f64) -> bool {
        !matches!(self.damage(controller, time), Damage::None)
    }

    /// The topmost grab under `p`: later parts, and a part's later
    /// grabs, are on top.
    fn hit(&self, controller: &dyn Controller, p: Pt) -> Option<Target> {
        let mut grabs = Vec::new();
        for (i, it) in self.items.iter().enumerate().rev() {
            if !self.shown(i, controller) {
                continue;
            }
            grabs.clear();
            it.part
                .grabs(it.rect, &self.frame(i, controller, 1.0, 0.0), &mut grabs);
            if let Some(g) = grabs.iter().rev().find(|g| g.area.contains(p)) {
                return Some(Target {
                    item: i,
                    gesture: g.gesture.clone(),
                });
            }
        }
        None
    }

    /// The pointer moved with no button down. Returns true if the hover
    /// target changed.
    pub fn pointer_move(&mut self, controller: &dyn Controller, p: Pt) -> bool {
        if let Some(m) = self.menu.as_mut() {
            let h = m.hit(controller, &self.face.theme, self.size, p);
            let changed = h != m.hover;
            m.hover = h;
            return changed;
        }
        let h = self.hit(controller, p);
        let changed = h != self.hover;
        self.hover = h;
        changed
    }

    /// The pointer left the face.
    pub fn pointer_exit(&mut self) {
        if self.drag.is_none() {
            self.hover = None;
        }
    }

    pub fn cursor(&self) -> Cursor {
        if self.drag.is_some() {
            return Cursor::Grabbing;
        }
        if let Some(m) = &self.menu {
            return if m.hover.is_some() {
                Cursor::Point
            } else {
                Cursor::Arrow
            };
        }
        match self.hover.as_ref().map(|t| &t.gesture) {
            Some(Gesture::Rotary { .. } | Gesture::Stepped { .. } | Gesture::Pad { .. }) => {
                Cursor::Grab
            }
            Some(_) => Cursor::Point,
            None => Cursor::Arrow,
        }
    }

    /// Button down at `p`; `clicks` is the click count (2 = double).
    pub fn pointer_down(
        &mut self,
        controller: &dyn Controller,
        p: Pt,
        mods: Mods,
        clicks: u32,
    ) -> bool {
        // An open menu takes the click: a row chooses, anywhere else closes it.
        if let Some(m) = self.menu.take() {
            if let Some(i) = m.hit(controller, &self.face.theme, self.size, p) {
                m.choose(controller, i);
            }
            return true;
        }
        let Some(target) = self.hit(controller, p) else {
            self.focus = None;
            return false;
        };
        self.hover = Some(target.clone());
        self.focus = Some(target.clone());
        let gesture = target.gesture.clone();
        match gesture {
            Gesture::Rotary { bind, .. } | Gesture::Stepped { bind, .. }
                if clicks >= 2 || mods.reset =>
            {
                let d = controller.default_normalized(bind.id);
                controller.begin(bind.id);
                controller.set(bind.id, Normalized::new(d));
                controller.end(bind.id);
            }
            Gesture::Rotary { bind, .. } | Gesture::Stepped { bind, .. } => {
                controller.begin(bind.id);
                self.drag = Some(Drag {
                    target: target.clone(),
                    from: p,
                    start: controller.normalized(bind.id),
                    fine: mods.fine,
                    moved: false,
                });
            }
            Gesture::Choose { bind, step } => {
                let n = controller.steps(bind.id);
                controller.begin(bind.id);
                controller.set(bind.id, Normalized::new(step_value(step, n)));
                controller.end(bind.id);
            }
            Gesture::Latch { bind } => {
                let on = controller.normalized(bind.id) >= 0.5;
                controller.begin(bind.id);
                controller.set(bind.id, Normalized::new(if on { 0.0 } else { 1.0 }));
                controller.end(bind.id);
            }
            Gesture::Momentary { bind } => {
                controller.begin(bind.id);
                controller.set(bind.id, Normalized::ONE);
                self.drag = Some(Drag {
                    target: target.clone(),
                    from: p,
                    start: 0.0,
                    fine: false,
                    moved: false,
                });
            }
            Gesture::Nudge { bind, delta } => {
                let n = controller.steps(bind.id).max(2);
                let s = i64::from(step_of(controller.normalized(bind.id), n)) + i64::from(delta);
                controller.begin(bind.id);
                controller.set(
                    bind.id,
                    Normalized::new(step_value(s.clamp(0, i64::from(n) - 1) as u32, n)),
                );
                controller.end(bind.id);
            }
            Gesture::Preset { delta } => {
                let n = controller.presets().len() as i64;
                if n > 0 {
                    let at = controller
                        .preset()
                        .map_or(if delta > 0 { -1 } else { 0 }, |p| p as i64);
                    controller.apply_preset((at + i64::from(delta)).rem_euclid(n) as usize);
                }
            }
            Gesture::Page { key, page } => {
                self.pages.insert(key, page);
            }
            Gesture::Menu { list, anchor } => {
                self.menu = Some(Menu::new(list, anchor));
            }
            Gesture::Open(request) => {
                self.open = Some(request);
            }
            Gesture::Pad { x, y, area } => {
                controller.begin(x.id);
                controller.begin(y.id);
                self.drag = Some(Drag {
                    target: target.clone(),
                    from: p,
                    start: 0.0,
                    fine: mods.fine,
                    moved: false,
                });
                set_pad(controller, x, y, area, p);
            }
        }
        true
    }

    pub fn pointer_drag(&mut self, controller: &dyn Controller, p: Pt, mods: Mods) {
        let Some(d) = self.drag.as_mut() else {
            return;
        };
        let gesture = d.target.gesture.clone();
        match gesture {
            Gesture::Rotary { bind, travel } => {
                if mods.fine != d.fine {
                    // Re-anchor so switching precision never jumps.
                    d.start = controller.normalized(bind.id);
                    d.from = p;
                    d.fine = mods.fine;
                }
                let along = (d.from.y - p.y) + 0.5 * (p.x - d.from.x);
                let k = if d.fine { 0.1 } else { 1.0 };
                d.moved |= along.abs() > 0.5;
                controller.set(
                    bind.id,
                    Normalized::new((d.start + along / travel * k).clamp(0.0, 1.0)),
                );
            }
            Gesture::Stepped { bind, pitch } => {
                let n = controller.steps(bind.id).max(2);
                let along = (d.from.y - p.y) + (p.x - d.from.x);
                let steps = (along / pitch).trunc() as i64;
                if steps != 0 {
                    d.moved = true;
                }
                let s0 = i64::from(step_of(d.start, n));
                let s = (s0 + steps).clamp(0, i64::from(n) - 1) as u32;
                controller.set(bind.id, Normalized::new(step_value(s, n)));
            }
            Gesture::Pad { x, y, area } => {
                d.moved = true;
                set_pad(controller, x, y, area, p);
            }
            _ => {}
        }
    }

    pub fn pointer_up(&mut self, controller: &dyn Controller) {
        let Some(d) = self.drag.take() else {
            return;
        };
        match d.target.gesture.clone() {
            Gesture::Rotary { bind, .. } => controller.end(bind.id),
            Gesture::Stepped { bind, .. } => {
                if !d.moved {
                    // A click without a drag steps forward, wrapping.
                    let n = controller.steps(bind.id).max(2);
                    let s = (step_of(d.start, n) + 1) % n;
                    controller.set(bind.id, Normalized::new(step_value(s, n)));
                }
                controller.end(bind.id);
            }
            Gesture::Momentary { bind } => {
                controller.set(bind.id, Normalized::ZERO);
                controller.end(bind.id);
            }
            Gesture::Pad { x, y, .. } => {
                controller.end(x.id);
                controller.end(y.id);
            }
            _ => {}
        }
    }

    /// Send one event (a [`Trace`](crate::Trace)'s line): what a
    /// platform view and a test driver both do. Returns true if the face
    /// used it.
    pub fn apply(&mut self, controller: &dyn Controller, act: &crate::Act) -> bool {
        use crate::Act;
        match *act {
            Act::Hover(p) => self.pointer_move(controller, p),
            Act::Press { at, mods, clicks } => self.pointer_down(controller, at, mods, clicks),
            Act::Move { at, mods } => {
                let dragging = self.drag.is_some();
                self.pointer_drag(controller, at, mods);
                dragging
            }
            Act::Release => {
                let dragging = self.drag.is_some();
                self.pointer_up(controller);
                dragging
            }
            Act::Wheel { at, lines, mods } => {
                self.wheel(controller, at, lines, mods);
                self.drag.is_none() && self.hit(controller, at).is_some()
            }
            Act::Key { key, mods } => self.key(controller, key, mods),
            Act::Exit => {
                self.pointer_exit();
                true
            }
        }
    }

    /// A key press. Returns true if the face used it (a key it does not
    /// use belongs to the host).
    pub fn key(&mut self, controller: &dyn Controller, key: Key, mods: Mods) -> bool {
        if key == Key::Escape && self.menu.take().is_some() {
            return true;
        }
        if let Some(m) = self.menu.as_mut() {
            // An open menu owns the list keys: Up and Down choose the
            // neighbouring row at once (audition presets from the
            // keyboard), Home and End the first and last; the menu stays
            // open. Any other key steps the focused control as usual.
            let n = m.labels(controller).len() as i64;
            let row = match key {
                Key::Up | Key::Down => {
                    let at = m
                        .hover
                        .or(m.current(controller))
                        .map_or(0, |i| i as i64 + if key == Key::Up { -1 } else { 1 });
                    Some(at.rem_euclid(n.max(1)))
                }
                Key::Home => Some(0),
                Key::End => Some(n - 1),
                _ => None,
            };
            if let Some(i) = row {
                if n > 0 {
                    m.hover = Some(i as usize);
                    m.choose(controller, i as usize);
                }
                return true;
            }
        }
        if key == Key::Escape {
            if let Some(d) = self.drag.take() {
                // Cancel: back to where the drag started, still bracketed.
                match d.target.gesture {
                    Gesture::Rotary { bind, .. } | Gesture::Stepped { bind, .. } => {
                        controller.set(bind.id, Normalized::new(d.start));
                        controller.end(bind.id);
                    }
                    Gesture::Momentary { bind } => {
                        controller.set(bind.id, Normalized::ZERO);
                        controller.end(bind.id);
                    }
                    Gesture::Pad { x, y, .. } => {
                        controller.end(x.id);
                        controller.end(y.id);
                    }
                    _ => {}
                }
                return true;
            }
            return self.focus.take().is_some();
        }
        if self.drag.is_some() {
            return false;
        }
        let Some(focus) = self.focus.as_ref() else {
            return false;
        };
        let up = matches!(key, Key::Up | Key::Right);
        let bind = match focus.gesture {
            Gesture::Rotary { bind, .. } => {
                let v = controller.normalized(bind.id);
                let k = if mods.fine { 0.001 } else { 0.01 };
                let to = match key {
                    Key::Home => 0.0,
                    Key::End => 1.0,
                    _ if up => v + k,
                    _ => v - k,
                };
                (bind, to.clamp(0.0, 1.0))
            }
            Gesture::Stepped { bind, .. }
            | Gesture::Choose { bind, .. }
            | Gesture::Nudge { bind, .. }
            | Gesture::Menu {
                list: crate::part::MenuList::Steps(bind) | crate::part::MenuList::Named(bind, _),
                ..
            } => {
                let n = controller.steps(bind.id).max(2);
                let last = last_step(&focus.gesture, n);
                let s = i64::from(step_of(controller.normalized(bind.id), n));
                let s = match key {
                    Key::Home => 0,
                    Key::End => last,
                    _ if up => s + 1,
                    _ => s - 1,
                };
                (bind, step_value(s.clamp(0, last) as u32, n))
            }
            Gesture::Menu {
                list: crate::part::MenuList::Presets,
                ..
            } => {
                // A closed preset menu steps the presets, as its wheel does.
                let n = controller.presets().len() as i64;
                if n == 0 {
                    return false;
                }
                let at = controller
                    .preset()
                    .map_or(if up { -1 } else { 0 }, |p| p as i64);
                let to = match key {
                    Key::Home => 0,
                    Key::End => n - 1,
                    _ if up => (at + 1).rem_euclid(n),
                    _ => (at - 1).rem_euclid(n),
                };
                controller.apply_preset(to as usize);
                return true;
            }
            _ => return false,
        };
        let (bind, to) = bind;
        controller.begin(bind.id);
        controller.set(bind.id, Normalized::new(to));
        controller.end(bind.id);
        true
    }

    /// Scroll over the face: `dy` in lines (positive = up / increase).
    /// The file request the last click made, if the view has not taken it
    /// yet: the view shows the platform's open dialog for it and hands the
    /// file chosen to [`OpenFile::choose`](crate::OpenFile::choose). A
    /// newer click replaces an untaken request.
    pub fn take_open(&mut self) -> Option<crate::part::OpenFile> {
        self.open.take()
    }

    pub fn wheel(&mut self, controller: &dyn Controller, p: Pt, dy: f64, mods: Mods) {
        if self.drag.is_some() {
            return;
        }
        let Some(target) = self.hit(controller, p) else {
            return;
        };
        match target.gesture {
            Gesture::Rotary { bind, .. } => {
                let k = if mods.fine { 0.002 } else { 0.01 };
                let v = (controller.normalized(bind.id) + dy * k).clamp(0.0, 1.0);
                controller.begin(bind.id);
                controller.set(bind.id, Normalized::new(v));
                controller.end(bind.id);
            }
            Gesture::Stepped { bind, .. }
            | Gesture::Menu {
                list: crate::part::MenuList::Steps(bind) | crate::part::MenuList::Named(bind, _),
                ..
            } => {
                let n = controller.steps(bind.id).max(2);
                let last = last_step(&target.gesture, n);
                let s = i64::from(step_of(controller.normalized(bind.id), n))
                    + if dy > 0.0 { 1 } else { -1 };
                let s = s.clamp(0, last) as u32;
                controller.begin(bind.id);
                controller.set(bind.id, Normalized::new(step_value(s, n)));
                controller.end(bind.id);
            }
            Gesture::Menu {
                list: crate::part::MenuList::Presets,
                ..
            } => {
                let n = controller.presets().len() as i64;
                if n > 0 {
                    let delta = if dy > 0.0 { -1 } else { 1 };
                    let at = controller
                        .preset()
                        .map_or(if delta > 0 { -1 } else { 0 }, |p| p as i64);
                    controller.apply_preset((at + delta).rem_euclid(n) as usize);
                }
            }
            _ => {}
        }
    }
}

/// What a frame must repaint (see [`Runtime::damage`]).
#[derive(Clone, Debug, PartialEq)]
pub enum Damage {
    /// Nothing changed.
    None,
    /// These patches of the face, in points (disjoint).
    Parts(Vec<Rect>),
    /// The whole face.
    Full,
}

/// The state slots of each part's memo after its reads: focus, then the
/// time while it animates.
const ITEM_STATE_SLOTS: usize = 2;
/// How far past its rect a part may paint (antialiasing, a glow's
/// stroke), in points: a patch restores this much around a part.
const PAINT_MARGIN: f64 = 2.0;
/// The part under the pointer may print its value wider than itself.
const HOVER_MARGIN: f64 = 24.0;

/// The last step a stepping gesture over `n` steps reaches: a named list
/// steps only over the names it has.
fn last_step(g: &Gesture, n: u32) -> i64 {
    match g {
        Gesture::Menu {
            list: crate::part::MenuList::Named(_, labels),
            ..
        } => ((labels.0)().len().max(1) as i64 - 1).min(i64::from(n) - 1),
        _ => i64::from(n) - 1,
    }
}

fn grow(r: Rect, by: f64) -> Rect {
    Rect {
        x: r.x - by,
        y: r.y - by,
        w: r.w + 2.0 * by,
        h: r.h + 2.0 * by,
    }
}

fn intersects(a: Rect, b: Rect) -> bool {
    a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
}

fn union(a: Rect, b: Rect) -> Rect {
    let (x, y) = (a.x.min(b.x), a.y.min(b.y));
    Rect {
        x,
        y,
        w: (a.x + a.w).max(b.x + b.w) - x,
        h: (a.y + a.h).max(b.y + b.h) - y,
    }
}

fn clip_to(r: Rect, to: Rect) -> Option<Rect> {
    let (x0, y0) = (r.x.max(to.x), r.y.max(to.y));
    let (x1, y1) = ((r.x + r.w).min(to.x + to.w), (r.y + r.h).min(to.y + to.h));
    (x1 > x0 && y1 > y0).then_some(Rect {
        x: x0,
        y: y0,
        w: x1 - x0,
        h: y1 - y0,
    })
}

/// Merge every pair of overlapping rects into their bounds, until they
/// are disjoint. True if any merged.
fn merge_overlapping(rects: &mut Vec<Rect>) -> bool {
    let mut merged = false;
    let mut i = 0;
    while i < rects.len() {
        let mut j = i + 1;
        let mut grew = false;
        while j < rects.len() {
            if intersects(rects[i], rects[j]) {
                rects[i] = union(rects[i], rects.swap_remove(j));
                grew = true;
            } else {
                j += 1;
            }
        }
        if grew {
            merged = true;
        } else {
            i += 1;
        }
    }
    merged
}

/// Copy `region` (points, at `scale` px/pt, rounded out to whole pixels)
/// of `base` into `out` (the same size).
fn restore(out: &mut Canvas, base: &Canvas, region: Rect, scale: f64) {
    let (w, h) = (base.w(), base.h());
    let x0 = ((region.x * scale).floor().max(0.0) as usize).min(w);
    let y0 = ((region.y * scale).floor().max(0.0) as usize).min(h);
    let x1 = (((region.x + region.w) * scale).ceil().max(0.0) as usize).min(w);
    let y1 = (((region.y + region.h) * scale).ceil().max(0.0) as usize).min(h);
    if x1 <= x0 || out.w() != w || out.h() != h {
        return;
    }
    let (from, to) = (base.pixels(), out.pixels_mut());
    for row in y0..y1 {
        let span = (row * w + x0) * 4..(row * w + x1) * 4;
        to[span.clone()].copy_from_slice(&from[span]);
    }
}

/// A gesture's identity as bits, for change detection (no formatting).
fn gesture_key(g: &Gesture) -> u64 {
    let (kind, a, b): (u64, u64, u64) = match *g {
        Gesture::Rotary { bind, .. } => (1, u64::from(bind.id.0), 0),
        Gesture::Stepped { bind, .. } => (2, u64::from(bind.id.0), 0),
        Gesture::Choose { bind, step } => (3, u64::from(bind.id.0), u64::from(step)),
        Gesture::Latch { bind } => (4, u64::from(bind.id.0), 0),
        Gesture::Momentary { bind } => (5, u64::from(bind.id.0), 0),
        Gesture::Pad { x, y, .. } => (6, u64::from(x.id.0), u64::from(y.id.0)),
        Gesture::Nudge { bind, delta } => (7, u64::from(bind.id.0), delta as u64),
        Gesture::Preset { delta } => (8, delta as u64, 0),
        Gesture::Page { key, page } => (9, u64::from(key), u64::from(page)),
        Gesture::Open(ref request) => (
            11,
            request.title.as_ptr() as usize as u64,
            request.select.map_or(0, |(bind, step)| {
                u64::from(bind.id.0) << 32 | u64::from(step)
            }),
        ),
        Gesture::Menu { list, .. } => (
            10,
            match list {
                crate::part::MenuList::Presets => 0,
                crate::part::MenuList::Steps(bind) => u64::from(bind.id.0) + 1,
                crate::part::MenuList::Named(bind, _) => u64::from(bind.id.0) + 1,
            },
            0,
        ),
    };
    (kind << 28) ^ (a << 8) ^ b.rotate_left(40)
}

fn set_pad(controller: &dyn Controller, x: Bind, y: Bind, area: Rect, p: Pt) {
    let nx = ((p.x - area.x) / area.w).clamp(0.0, 1.0);
    let ny = (1.0 - (p.y - area.y) / area.h).clamp(0.0, 1.0);
    controller.set(x.id, Normalized::new(nx));
    controller.set(y.id, Normalized::new(ny));
}
