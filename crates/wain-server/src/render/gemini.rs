//! The Gemini-backed [`Renderer`].
//!
//! Google's image models take pictures and an instruction and return an
//! edited picture. This calls the Interactions API over HTTP directly, as
//! the Claude client does for suggestions.

use std::time::Duration;

use base64::Engine;
use serde_json::{Value, json};

use super::{Picture, RenderError, RenderInput, Renderer};
use crate::mail::BoxFuture;

const API_URL: &str = "https://generativelanguage.googleapis.com/v1beta/interactions";
/// The revision of the API this was written against.
const API_REVISION: &str = "2026-05-20";
/// Google's general-purpose image model for editing with reference images.
pub const DEFAULT_MODEL: &str = "gemini-nano-banana-2.1";
/// About two thousand pixels on the long side: the size the app stores
/// photos at, so the result can stand in for the photo.
const IMAGE_SIZE: &str = "2K";
/// Image models are slow: tens of seconds is normal.
const TIMEOUT: Duration = Duration::from_secs(180);

pub struct GeminiRenderer {
    http: reqwest::Client,
    api_key: String,
    model: String,
}

impl GeminiRenderer {
    pub fn new(api_key: String, model: Option<String>) -> Result<GeminiRenderer, reqwest::Error> {
        let http = reqwest::Client::builder().timeout(TIMEOUT).build()?;
        Ok(GeminiRenderer {
            http,
            api_key,
            model: model.unwrap_or_else(|| DEFAULT_MODEL.to_owned()),
        })
    }

    async fn request(&self, input: &RenderInput) -> Result<Picture, RenderError> {
        let failed =
            |context: &str, detail: String| RenderError::Failed(format!("{context}: {detail}"));

        let response = self
            .http
            .post(API_URL)
            .header("x-goog-api-key", &self.api_key)
            .header("Api-Revision", API_REVISION)
            .json(&request_body(&self.model, input))
            .send()
            .await
            .map_err(|error| failed("request", error.to_string()))?;

        let status = response.status();
        let body: Value = response
            .json()
            .await
            .map_err(|error| failed("response body", error.to_string()))?;
        if !status.is_success() {
            // The API's error object says what was wrong; it holds no secrets.
            return Err(failed("api", format!("{status}: {}", body["error"])));
        }
        parse_response(&body)
    }
}

impl Renderer for GeminiRenderer {
    fn render<'a>(&'a self, input: &'a RenderInput) -> BoxFuture<'a, Result<Picture, RenderError>> {
        Box::pin(self.request(input))
    }
}

fn request_body(model: &str, input: &RenderInput) -> Value {
    let image = |picture: &Picture| {
        json!({
            "type": "image",
            "mime_type": picture.media_type,
            "data": base64::engine::general_purpose::STANDARD.encode(&picture.bytes),
        })
    };
    json!({
        "model": model,
        // The brief calls these "the first image" and "the second image".
        "input": [
            { "type": "text", "text": input.brief },
            image(&input.photo),
            image(&input.sketch),
        ],
        "response_format": {
            "type": "image",
            "mime_type": "image/jpeg",
            "image_size": IMAGE_SIZE,
        },
    })
}

/// Picks the picture out of a finished interaction. The model's answer is a
/// list of steps; the picture is an image block in a `model_output` step.
/// Steps of other types can hold drafts, which are not wanted.
fn parse_response(body: &Value) -> Result<Picture, RenderError> {
    let steps = body["steps"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let image = steps
        .iter()
        .filter(|step| step["type"] == "model_output")
        .flat_map(|step| step["content"].as_array().into_iter().flatten())
        .filter(|block| block["type"] == "image")
        .filter_map(|block| block["data"].as_str())
        .next_back();

    let Some(data) = image else {
        // Finished without a picture: the model answered in words instead,
        // which is how it declines.
        return Err(match body["status"].as_str() {
            Some("completed") => RenderError::Refused,
            status => RenderError::Failed(format!(
                "no image in the response: status {status:?}, errors {}",
                body["errors"]
            )),
        });
    };
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .map_err(|error| RenderError::Failed(format!("image data: {error}")))?;
    // The handler works out the real type from the bytes.
    Ok(Picture {
        bytes,
        media_type: "image/jpeg",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input() -> RenderInput {
        RenderInput {
            photo: Picture {
                bytes: b"photo".to_vec(),
                media_type: "image/jpeg",
            },
            sketch: Picture {
                bytes: b"sketch".to_vec(),
                media_type: "image/png",
            },
            brief: "Paint it in.".to_owned(),
        }
    }

    #[test]
    fn the_request_sends_the_brief_then_the_photo_then_the_sketch() {
        let body = request_body("a-model", &input());
        assert_eq!(body["model"], "a-model");
        let parts = body["input"].as_array().unwrap();
        assert_eq!(parts[0], json!({ "type": "text", "text": "Paint it in." }));
        assert_eq!(parts[1]["type"], "image");
        assert_eq!(parts[1]["mime_type"], "image/jpeg");
        assert_eq!(parts[1]["data"], "cGhvdG8=");
        assert_eq!(parts[2]["mime_type"], "image/png");
        assert_eq!(parts[2]["data"], "c2tldGNo");
        assert_eq!(body["response_format"]["type"], "image");
    }

    #[test]
    fn the_picture_is_the_last_image_the_model_put_out() {
        let body = json!({
            "status": "completed",
            "steps": [
                // A draft made while thinking is not the answer.
                { "type": "thought", "content": [{ "type": "image", "data": "ZHJhZnQ=" }] },
                { "type": "model_output", "content": [
                    { "type": "text", "text": "Here it is." },
                    { "type": "image", "mime_type": "image/jpeg", "data": "ZmluYWw=" },
                ] },
            ],
        });
        assert_eq!(parse_response(&body).unwrap().bytes, b"final");
    }

    #[test]
    fn an_answer_in_words_alone_is_a_refusal() {
        let body = json!({
            "status": "completed",
            "steps": [{ "type": "model_output", "content": [
                { "type": "text", "text": "I can't edit this image." },
            ] }],
        });
        assert!(matches!(parse_response(&body), Err(RenderError::Refused)));
    }

    #[test]
    fn an_unfinished_or_garbled_answer_is_a_failure() {
        let failed = json!({ "status": "failed", "errors": [{ "message": "overloaded" }] });
        match parse_response(&failed) {
            Err(RenderError::Failed(detail)) => assert!(detail.contains("overloaded"), "{detail}"),
            _ => panic!("expected a failure"),
        }
        let garbled = json!({
            "status": "completed",
            "steps": [{ "type": "model_output", "content": [
                { "type": "image", "data": "not base64!" },
            ] }],
        });
        assert!(matches!(
            parse_response(&garbled),
            Err(RenderError::Failed(_))
        ));
    }
}
