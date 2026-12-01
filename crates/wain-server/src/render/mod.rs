//! Photoreal renderings of a design on a wall.
//!
//! The app can already draw a design over the wall's photo, in perspective,
//! as flat shapes. This turns that sketch into a picture of the finished
//! job. An image model is given the photo and the sketch and asked to paint
//! the trim in where the sketch shows it, with the room's own light and
//! shadow, and to leave everything else alone.
//!
//! The model decides nothing about the design. Where each piece goes comes
//! from the sketch, which the app draws from the engine's layout; what the
//! pieces are comes from the brief, which is written here from the same
//! layout. The result is an impression for the user to look at. It is never
//! measured, and the plan and cut list do not depend on it.

mod gemini;

use axum::Json;
use axum::extract::{Multipart, State};
use base64::Engine;
use serde::Serialize;
use wain_core::{Length, PartKind, Project, StyleKind, Wall, WallLayout, format_length};

pub use gemini::GeminiRenderer;

use crate::AppState;
use crate::auth::CurrentUser;
use crate::credits::{self, RENDERING_COST};
use crate::error::ApiError;
use crate::mail::BoxFuture;
use crate::suggest::image_type;

/// Largest photo or sketch accepted. The web app sends both well below this.
const MAX_IMAGE_BYTES: usize = 6 * 1024 * 1024;
/// Largest request: the two images, the project and the form around them.
pub const UPLOAD_LIMIT: usize = 2 * MAX_IMAGE_BYTES + 1024 * 1024;

/// An image and what kind it is.
#[derive(Clone)]
pub struct Picture {
    pub bytes: Vec<u8>,
    pub media_type: &'static str,
}

/// What the model is given.
pub struct RenderInput {
    /// The wall as it is now.
    pub photo: Picture,
    /// The same photo with the design drawn over it as flat shapes.
    pub sketch: Picture,
    /// What the shapes are and how to paint them, in words.
    pub brief: String,
}

#[derive(Debug)]
pub enum RenderError {
    /// The model declined, or answered without a picture.
    Refused,
    /// The request failed. The detail is for the log, not the user.
    Failed(String),
}

/// Something that can paint a design onto a photo. A trait so tests can run
/// without calling a real model, and so the model can be changed.
pub trait Renderer: Send + Sync {
    fn render<'a>(&'a self, input: &'a RenderInput) -> BoxFuture<'a, Result<Picture, RenderError>>;
}

/// Development only: hands the sketch straight back and calls no model, so
/// the feature can be exercised without an API key or any cost.
pub struct CannedRenderer;

impl Renderer for CannedRenderer {
    fn render<'a>(&'a self, input: &'a RenderInput) -> BoxFuture<'a, Result<Picture, RenderError>> {
        Box::pin(async move { Ok(input.sketch.clone()) })
    }
}

#[derive(Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct RenderingResponse {
    /// The picture, base64-encoded.
    pub image: String,
    /// Its type, e.g. `image/jpeg`.
    pub media_type: String,
    /// The account's balance after this request.
    pub credits: i32,
}

/// `POST /renderings`: multipart with `project` (JSON), `wall` (index),
/// `photo` (the photo of that wall) and `sketch` (the same photo with the
/// design drawn on it). Costs [`RENDERING_COST`] credits, which are returned
/// if no picture comes back.
pub async fn create_rendering(
    State(state): State<AppState>,
    user: CurrentUser,
    multipart: Multipart,
) -> Result<Json<RenderingResponse>, ApiError> {
    let renderer = state.renderer.clone().ok_or(ApiError::Unavailable(
        "Photoreal renderings are not set up on this server.",
    ))?;
    let form = read_form(multipart).await?;

    // Everything is checked before the user is charged.
    let plan = wain_core::plan(&form.project)
        .map_err(|invalid| ApiError::InvalidProject(invalid.issues))?;
    let (wall, layout) = form
        .project
        .walls
        .get(form.wall)
        .zip(plan.walls.get(form.wall))
        .ok_or_else(|| ApiError::BadRequest("That wall is not in the project.".to_owned()))?;
    let picture = |bytes: Vec<u8>, what: &str| {
        image_type(&bytes)
            .map(|media_type| Picture { bytes, media_type })
            .ok_or_else(|| ApiError::BadRequest(format!("The {what} must be a JPEG, PNG or WebP.")))
    };
    let input = RenderInput {
        photo: picture(form.photo, "photo")?,
        sketch: picture(form.sketch, "sketch")?,
        brief: brief(&form.project, wall, layout),
    };

    let charge = credits::spend(&state.db, user.id, RENDERING_COST, "rendering").await?;
    let outcome = match renderer.render(&input).await {
        // What comes back is shown as an image, so it has to be one.
        Ok(picture) => match image_type(&picture.bytes) {
            Some(media_type) => Ok(Picture {
                media_type,
                ..picture
            }),
            None => {
                tracing::error!("the image model returned something that is not an image");
                Err(ApiError::Upstream(
                    "The picture could not be made. You were not charged; try again shortly.",
                ))
            }
        },
        Err(RenderError::Refused) => Err(ApiError::Upstream(
            "The AI could not make a picture from this photo. You were not charged.",
        )),
        Err(RenderError::Failed(error)) => {
            tracing::error!(%error, "rendering request failed");
            Err(ApiError::Upstream(
                "The AI service did not respond. You were not charged; try again shortly.",
            ))
        }
    };

    match outcome {
        Ok(picture) => Ok(Json(RenderingResponse {
            image: base64::engine::general_purpose::STANDARD.encode(&picture.bytes),
            media_type: picture.media_type.to_owned(),
            credits: credits::balance(&state.db, user.id).await?,
        })),
        Err(error) => {
            credits::refund(&state.db, charge).await?;
            Err(error)
        }
    }
}

struct Form {
    project: Project,
    wall: usize,
    photo: Vec<u8>,
    sketch: Vec<u8>,
}

async fn read_form(mut multipart: Multipart) -> Result<Form, ApiError> {
    let bad = |message: &str| ApiError::BadRequest(message.to_owned());
    let (mut project, mut wall, mut photo, mut sketch) = (None, None, None, None);

    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|_| bad("The upload could not be read."))?
    {
        let name = field.name().unwrap_or_default().to_owned();
        let bytes = field
            .bytes()
            .await
            .map_err(|_| bad("The upload could not be read, or a picture is too large."))?;
        match name.as_str() {
            "project" => {
                let parsed: Project = serde_json::from_slice(&bytes)
                    .map_err(|error| ApiError::BadRequest(format!("invalid project: {error}")))?;
                project = Some(parsed);
            }
            "wall" => {
                let index = std::str::from_utf8(&bytes)
                    .ok()
                    .and_then(|text| text.trim().parse().ok());
                wall = Some(index.ok_or_else(|| bad("`wall` must be a wall index."))?);
            }
            "photo" | "sketch" => {
                if bytes.len() > MAX_IMAGE_BYTES {
                    return Err(bad("A picture is too large."));
                }
                let slot = if name == "photo" {
                    &mut photo
                } else {
                    &mut sketch
                };
                *slot = Some(bytes.to_vec());
            }
            _ => {}
        }
    }

    match (project, wall, photo, sketch) {
        (Some(project), Some(wall), Some(photo), Some(sketch)) => Ok(Form {
            project,
            wall,
            photo,
            sketch,
        }),
        _ => Err(bad(
            "`project`, `wall`, `photo` and `sketch` are all required.",
        )),
    }
}

/// Tells the model what the shapes in the sketch are. Written from the
/// engine's layout, never from anything the client says about the design.
fn brief(project: &Project, wall: &Wall, layout: &WallLayout) -> String {
    let size = |length: Length| format_length(length, &project.units);
    let count = |kind: PartKind| layout.parts.iter().filter(|part| part.kind == kind).count();
    let style = &project.design.style;
    let top = size(style.top());

    let treatment = match style.kind() {
        StyleKind::BoardAndBatten => format!(
            "board and batten: {} flat vertical battens, evenly spaced, standing on the baseboard \
             and capped by a flat horizontal top rail whose top edge is {top} above the floor. \
             The wall between the battens is painted the same colour as the battens, so the whole \
             area below the rail reads as one painted, panelled surface",
            count(PartKind::Batten),
        ),
        StyleKind::ShakerPanel => format!(
            "shaker panelling: flat stiles ({} of them) and rails framing recessed rectangular \
             panels, with the top of the top rail {top} above the floor. Stiles, rails and the \
             panels between them are all painted the same colour",
            count(PartKind::Stile),
        ),
        StyleKind::PictureFrame => format!(
            "picture-frame wainscoting: a moulded chair rail with its top {top} above the floor, \
             and beneath it a row of rectangular boxes made of thin panel moulding applied to the \
             wall ({} strips of moulding in all). The wall below the chair rail, inside and around \
             the boxes, is painted the same colour as the mouldings",
            count(PartKind::FrameMoulding),
        ),
    };
    let baseboard = if project.design.baseboard.existing {
        "The existing baseboard stays as it is."
    } else {
        "A new baseboard, painted to match, runs along the floor."
    };

    format!(
        "The first image is a photo of a wall in someone's home. The wall is {} wide and the \
         ceiling is {} high. The second image is the same photo with a flat diagram drawn over \
         it in the colour the wainscoting will be painted, which is {colour} ({paint}). The \
         diagram marks exactly where new wainscoting is to be installed: \
         {treatment}. {baseboard}\n\n\
         Produce the first image again with that wainscoting actually built and painted, as a \
         photograph of the finished room.\n\n\
         - Put every rail, batten, stile and moulding exactly where the diagram has it: same \
         positions, same count, same widths, same height, in the same perspective. Do not add, \
         remove, move or restyle any of them.\n\
         - Make it real woodwork: boards with a little thickness standing off the wall, crisp \
         edges, soft shadows and highlights that match the light already in the room, and a \
         smooth semi-gloss painted finish in {colour}, the colour of the diagram.\n\
         - Leave everything else exactly as it is in the first image: the camera position and \
         framing, the wall colour above the wainscoting, the floor, ceiling, doors, windows, \
         outlets, switches, furniture and anything else in the room. The trim stops at door and \
         window casings and goes around outlets and switches, as the diagram shows.\n\
         - Keep the picture the same shape as the first image. Do not add text, labels, \
         borders or people.",
        size(wall.width),
        size(wall.height),
        colour = project.design.paint.name(),
        paint = project.design.paint,
    )
}
