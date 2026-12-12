use std::collections::HashMap;
use std::panic::Location;
use std::sync::Arc;

use gpui::{
    div, point, px, relative, size, AnyElement, App, AvailableSpace, Bounds, Corners, Element,
    ElementId, Global, GlobalElementId, ImgResourceLoader, InspectorElementId, IntoElement,
    LayoutId, ObjectFit, ParentElement, Pixels, RenderImage, Resource, Size, Styled, Window,
};

#[derive(Default)]
pub(super) struct LazyImageSizes(HashMap<Resource, Size<Pixels>>);

impl Global for LazyImageSizes {}

pub(super) struct LazyImage {
    pub(super) resource: Resource,
    pub(super) explicit: (Option<Pixels>, Option<Pixels>),
}

impl IntoElement for LazyImage {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

fn is_svg_resource(resource: &Resource) -> bool {
    let raw = match resource {
        Resource::Uri(uri) => uri.as_ref(),
        Resource::Path(path) => path.to_str().unwrap_or_default(),
        Resource::Embedded(name) => name.as_ref(),
    };
    let clean = raw.split(['?', '#']).next().unwrap_or(raw);
    clean
        .rsplit('.')
        .next()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"))
}

fn fit_image_size(
    explicit: (Option<Pixels>, Option<Pixels>),
    natural: Option<Size<Pixels>>,
    avail_w: Option<Pixels>,
) -> Size<Pixels> {
    let clamp = |mut w: Pixels, mut h: Pixels| {
        if let Some(max) = avail_w {
            if w > max && w > px(0.) {
                h *= f32::from(max) / f32::from(w);
                w = max;
            }
        }
        size(w, h)
    };
    match (explicit, natural) {
        ((Some(w), Some(h)), _) => clamp(w, h),
        ((Some(w), None), Some(nat)) if nat.width > px(0.) => {
            let h = w * (f32::from(nat.height) / f32::from(nat.width));
            clamp(w, h)
        }
        ((None, Some(h)), Some(nat)) if nat.height > px(0.) => {
            let w = h * (f32::from(nat.width) / f32::from(nat.height));
            clamp(w, h)
        }
        ((None, None), Some(nat)) if nat.width > px(0.) && nat.height > px(0.) => {
            clamp(nat.width, nat.height)
        }
        _ => size(px(0.), px(0.)),
    }
}

fn visible_in_mask(bounds: Bounds<Pixels>, window: &Window) -> bool {
    let mask = window.content_mask().bounds;
    let scale = window.scale_factor();
    if bounds.size.width > px(0.) && bounds.size.height > px(0.) {
        let clipped = bounds.intersect(&mask);
        clipped.size.width * scale >= px(1.) && clipped.size.height * scale >= px(1.)
    } else {
        bounds.origin.y >= mask.top()
            && bounds.origin.y <= mask.bottom()
            && bounds.origin.x >= mask.left()
            && bounds.origin.x <= mask.right()
    }
}

impl Element for LazyImage {
    type RequestLayoutState = ();
    type PrepaintState = Option<Arc<RenderImage>>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let natural = cx
            .try_global::<LazyImageSizes>()
            .and_then(|sizes| sizes.0.get(&self.resource).copied());
        let explicit = self.explicit;
        let layout = window.request_measured_layout(
            gpui::Style::default(),
            move |known, available, _, _| {
                let avail_w = known.width.or(match available.width {
                    AvailableSpace::Definite(w) => Some(w),
                    _ => None,
                });
                let target = fit_image_size(explicit, natural, avail_w);
                size(
                    known.width.unwrap_or(target.width),
                    known.height.unwrap_or(target.height),
                )
            },
        );
        (layout, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        if !visible_in_mask(bounds, window) {
            return None;
        }
        let Some(Ok(data)) = window.use_asset::<ImgResourceLoader>(&self.resource, cx) else {
            return None;
        };
        let scale = if is_svg_resource(&self.resource) {
            2.0
        } else {
            1.0
        };
        let pixels = data.size(0);
        let natural = size(
            px(pixels.width.0 as f32 / scale),
            px(pixels.height.0 as f32 / scale),
        );
        let sizes = cx.default_global::<LazyImageSizes>();
        if sizes.0.len() >= 4096 && !sizes.0.contains_key(&self.resource) {
            sizes.0.clear();
        }
        if sizes.0.insert(self.resource.clone(), natural) != Some(natural) {
            let view = window.current_view();
            cx.defer(move |cx| cx.notify(view));
        }
        (bounds.size.width > px(0.) && bounds.size.height > px(0.)).then_some(data)
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        image: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(data) = image.as_ref() else {
            return;
        };
        if data.frame_count() == 0 {
            return;
        }
        let image_bounds = ObjectFit::Contain.get_bounds(bounds, data.size(0));
        if window
            .paint_image(
                bounds,
                image_bounds,
                Corners::default(),
                data.clone(),
                0,
                false,
            )
            .is_ok()
        {
            cx.decoded_image_drawn::<ImgResourceLoader>(&self.resource, data);
        }
    }
}

pub(super) const UNSIZED_PICTURE: Size<Pixels> = size(px(320.), px(120.));
pub(super) const STRIP_GAP: f32 = 8.;
const STRIP_TALLEST: f32 = 440.;
const STRIP_SHORTEST: f32 = 140.;
/// A picture at least this much wider than tall fills the column when it stands alone.
const WIDE_PICTURE: f32 = 4. / 3.;

/// Where each picture of a strip sits inside `width`, and how tall the strip is. A lone
/// wide picture fills the width and a lone narrow one is centred, no taller than
/// `STRIP_TALLEST`. Pictures together share rows of one height edge to edge, starting a new
/// row before one would fall under `STRIP_SHORTEST`. None is drawn larger than its own size.
pub(super) fn strip_tiles(
    naturals: &[Size<Pixels>],
    width: Pixels,
) -> (Vec<Bounds<Pixels>>, Pixels) {
    let width = f32::from(width).max(0.);
    let shape = |natural: &Size<Pixels>| {
        f32::from(natural.width).max(1.) / f32::from(natural.height).max(1.)
    };
    let lone = |natural: &Size<Pixels>| {
        let (w, h) = (f32::from(natural.width), f32::from(natural.height));
        let tallest = if shape(natural) >= WIDE_PICTURE {
            f32::INFINITY
        } else {
            STRIP_TALLEST
        };
        let scale = (width / w.max(1.)).min(tallest / h.max(1.)).min(1.);
        (w * scale, h * scale)
    };
    let spanning = |row: &[Size<Pixels>]| {
        let gaps = STRIP_GAP * row.len().saturating_sub(1) as f32;
        let shapes: f32 = row.iter().map(shape).sum();
        (width - gaps).max(0.) / shapes
    };
    let row_height = |row: &[Size<Pixels>]| {
        let smallest = row
            .iter()
            .map(|natural| f32::from(natural.height))
            .fold(STRIP_TALLEST, f32::min);
        spanning(row).min(smallest)
    };
    let mut rows: Vec<Vec<Size<Pixels>>> = Vec::new();
    for natural in naturals {
        let joins = rows.last().is_some_and(|row| {
            let wider: Vec<_> = row.iter().chain([natural]).copied().collect();
            spanning(&wider) >= STRIP_SHORTEST
        });
        match rows.last_mut() {
            Some(row) if joins => row.push(*natural),
            _ => rows.push(vec![*natural]),
        }
    }
    let mut tiles = Vec::with_capacity(naturals.len());
    let mut top = 0.;
    for (ix, row) in rows.iter().enumerate() {
        if ix > 0 {
            top += STRIP_GAP;
        }
        let sizes: Vec<(f32, f32)> = match row.as_slice() {
            [one] => vec![lone(one)],
            many => {
                let height = row_height(many);
                many.iter()
                    .map(|natural| (height * shape(natural), height))
                    .collect()
            }
        };
        let used = sizes.iter().map(|(w, _)| w).sum::<f32>()
            + STRIP_GAP * sizes.len().saturating_sub(1) as f32;
        let mut left = ((width - used) / 2.).max(0.);
        let mut tallest: f32 = 0.;
        for (w, h) in sizes {
            tiles.push(Bounds::new(point(px(left), px(top)), size(px(w), px(h))));
            left += w + STRIP_GAP;
            tallest = tallest.max(h);
        }
        top += tallest;
    }
    (tiles, px(top))
}

/// Pictures laid out by `strip_tiles`, each drawn to fill its place.
pub(super) struct Strip {
    pub(super) tiles: Vec<AnyElement>,
    pub(super) naturals: Vec<Size<Pixels>>,
}

impl IntoElement for Strip {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Strip {
    type RequestLayoutState = ();
    type PrepaintState = Vec<AnyElement>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        _: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let naturals = self.naturals.clone();
        let mut style = gpui::Style::default();
        style.size.width = relative(1.).into();
        style.min_size.width = px(0.).into();
        let layout = window.request_measured_layout(style, move |known, available, _, _| {
            let width = known.width.unwrap_or(match available.width {
                AvailableSpace::Definite(width) => width,
                AvailableSpace::MinContent => px(0.),
                AvailableSpace::MaxContent => naturals.iter().map(|natural| natural.width).sum(),
            });
            size(
                width,
                known.height.unwrap_or(strip_tiles(&naturals, width).1),
            )
        });
        (layout, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let (places, _) = strip_tiles(&self.naturals, bounds.size.width);
        std::mem::take(&mut self.tiles)
            .into_iter()
            .zip(places)
            .map(|(tile, place)| {
                let mut placed = div()
                    .w(place.size.width)
                    .h(place.size.height)
                    .child(tile)
                    .into_any_element();
                placed.prepaint_as_root(
                    bounds.origin + place.origin,
                    place.size.map(AvailableSpace::Definite),
                    window,
                    cx,
                );
                placed
            })
            .collect()
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        placed: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        for tile in placed {
            tile.paint(window, cx);
        }
    }
}
