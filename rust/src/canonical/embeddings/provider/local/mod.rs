mod assets;

use anyhow::{Context, Result, anyhow, ensure};
use candle_core::{DType, Device, Tensor};
use candle_nn::VarBuilder;
use candle_transformers::models::bert::{BertModel, Config};
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::path::{Component, Path};
use std::sync::{Arc, LazyLock, Mutex};
use tokenizers::{Encoding, PaddingParams, Tokenizer, TruncationParams};

pub(super) const DEFAULT_MODEL: &str = "all-MiniLM-L6-v2";

static MODELS: LazyLock<Mutex<HashMap<String, Arc<Encoder>>>> = LazyLock::new(Mutex::default);

pub(super) fn vectors(name: &str, texts: &[String]) -> Result<Vec<Vec<f64>>> {
    if texts.is_empty() {
        return Ok(Vec::new());
    }
    let encoder = {
        let mut models = MODELS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(encoder) = models.get(name) {
            encoder.clone()
        } else {
            let root = assets::locate(name)?;
            let encoder = Arc::new(Encoder::load(&root)?);
            models.insert(name.to_owned(), encoder.clone());
            encoder
        }
    };
    let mut out = Vec::with_capacity(texts.len());
    for batch in texts.chunks(32) {
        out.extend(encoder.encode(batch)?);
    }
    Ok(out)
}

#[derive(Deserialize)]
struct Module {
    path: String,
    #[serde(rename = "type")]
    kind: String,
}

struct Encoder {
    model: BertModel,
    tokenizer: Tokenizer,
    normalize: bool,
    lower_case: bool,
    prompt: String,
}

fn json(path: &Path) -> Result<Value> {
    Ok(serde_json::from_slice(
        &fs::read(path).with_context(|| format!("reading {}", path.display()))?,
    )?)
}
fn optional_json(path: &Path) -> Result<Value> {
    if path.try_exists()? {
        json(path)
    } else {
        Ok(Value::Null)
    }
}

impl Encoder {
    fn load(root: &Path) -> Result<Self> {
        let modules: Vec<Module> = serde_json::from_value(json(&root.join("modules.json"))?)?;
        let kinds: Vec<_> = modules
            .iter()
            .map(|m| match m.kind.as_str() {
                "sentence_transformers.models.Transformer"
                | "sentence_transformers.base.modules.transformer.Transformer" => "transformer",
                "sentence_transformers.models.Pooling"
                | "sentence_transformers.sentence_transformer.modules.pooling.Pooling" => "pooling",
                "sentence_transformers.models.Normalize"
                | "sentence_transformers.sentence_transformer.modules.normalize.Normalize" => {
                    "normalize"
                }
                other => other,
            })
            .collect();
        let normalize = kinds == ["transformer", "pooling", "normalize"];
        ensure!(
            normalize || kinds == ["transformer", "pooling"],
            "unsupported sentence-transformer pipeline: {kinds:?}"
        );
        ensure!(
            modules.iter().all(|m| Path::new(&m.path)
                .components()
                .all(|part| matches!(part, Component::Normal(_) | Component::CurDir))),
            "model module paths must be relative to the model directory"
        );
        let settings = optional_json(&root.join("config_sentence_transformers.json"))?;
        ensure!(
            settings["truncate_dim"].is_null(),
            "model truncate_dim is unsupported"
        );
        let prompt = settings["default_prompt_name"]
            .as_str()
            .map(|name| {
                settings["prompts"][name]
                    .as_str()
                    .context("missing default prompt")
            })
            .transpose()?
            .unwrap_or_default()
            .to_owned();
        let pooling = json(&root.join(&modules[1].path).join("config.json"))?;
        let fields = pooling
            .as_object()
            .context("expected a pooling configuration")?;
        let means = if let Some(mode) = pooling.get("pooling_mode") {
            mode == "mean" || mode == &serde_json::json!(["mean"])
        } else {
            pooling["pooling_mode_mean_tokens"] == true
                && fields.iter().all(|(k, v)| {
                    !k.starts_with("pooling_mode_") || k == "pooling_mode_mean_tokens" || v == false
                })
        };
        ensure!(means, "only mean-token pooling is supported");
        ensure!(
            prompt.is_empty() || pooling["include_prompt"] != false,
            "prompt-exclusive pooling is unsupported"
        );
        let root = root.join(&modules[0].path);
        let raw = json(&root.join("config.json"))?;
        ensure!(
            raw["model_type"] == "bert"
                && raw["is_decoder"] != true
                && raw["add_cross_attention"] != true,
            "only BERT sentence encoders are supported"
        );
        let config: Config = serde_json::from_value(raw)?;
        ensure!(
            pooling["embedding_dimension"]
                .as_u64()
                .or(pooling["word_embedding_dimension"].as_u64())
                == Some(config.hidden_size as u64),
            "unexpected pooling dimension"
        );
        let sentence = optional_json(&root.join("sentence_bert_config.json"))?;
        let tokenizer_config = optional_json(&root.join("tokenizer_config.json"))?;
        ensure!(
            tokenizer_config["padding_side"].as_str().unwrap_or("right") == "right",
            "only right-padded BERT encoders are supported"
        );
        ensure!(
            sentence["transformer_task"]
                .as_str()
                .unwrap_or("feature-extraction")
                == "feature-extraction"
                && sentence["module_output_name"]
                    .as_str()
                    .unwrap_or("token_embeddings")
                    == "token_embeddings"
                && sentence["modality_config"]["text"]["method_output_name"]
                    .as_str()
                    .unwrap_or("last_hidden_state")
                    == "last_hidden_state",
            "unsupported sentence-transformer encoder output"
        );
        let direction = match tokenizer_config["truncation_side"]
            .as_str()
            .unwrap_or("right")
        {
            "right" => tokenizers::TruncationDirection::Right,
            "left" => tokenizers::TruncationDirection::Left,
            other => anyhow::bail!("unsupported truncation side: {other}"),
        };
        let max_length = sentence["max_seq_length"]
            .as_u64()
            .or(tokenizer_config["model_max_length"].as_u64())
            .unwrap_or(config.max_position_embeddings as u64)
            .min(config.max_position_embeddings as u64) as usize;
        ensure!(
            max_length >= 2,
            "max_seq_length must accommodate special tokens"
        );
        let mut tokenizer =
            Tokenizer::from_file(root.join("tokenizer.json")).map_err(|e| anyhow!("{e}"))?;
        tokenizer
            .with_truncation(Some(TruncationParams {
                max_length,
                direction,
                ..Default::default()
            }))
            .map_err(|e| anyhow!("{e}"))?;
        tokenizer.with_padding(Some(PaddingParams {
            pad_id: config.pad_token_id.try_into()?,
            ..Default::default()
        }));
        let weights =
            fs::read(root.join("model.safetensors")).context("reading BERT model.safetensors")?;
        let vb = VarBuilder::from_buffered_safetensors(weights, DType::F32, &Device::Cpu)?;
        Ok(Self {
            model: BertModel::load(vb, &config)?,
            tokenizer,
            normalize,
            lower_case: sentence["do_lower_case"] == true,
            prompt,
        })
    }

    fn encode(&self, batch: &[String]) -> Result<Vec<Vec<f64>>> {
        let texts = batch
            .iter()
            .map(|s| {
                let input = format!("{}{s}", self.prompt);
                if self.lower_case {
                    input.trim().to_lowercase()
                } else {
                    input.trim().to_owned()
                }
            })
            .collect::<Vec<_>>();
        let encoded = self
            .tokenizer
            .encode_batch(texts, true)
            .map_err(|e| anyhow!("{e}"))?;
        let tensor = |field: fn(&Encoding) -> &[u32]| {
            let flat = encoded.iter().flat_map(field).copied().collect::<Vec<_>>();
            Tensor::from_vec(flat, (encoded.len(), encoded[0].len()), &Device::Cpu)
        };
        let ids = tensor(Encoding::get_ids)?;
        let types = tensor(Encoding::get_type_ids)?;
        let mask = tensor(Encoding::get_attention_mask)?;
        let hidden = self.model.forward(&ids, &types, Some(&mask))?;
        let weights = mask.to_dtype(DType::F32)?.unsqueeze(2)?;
        let sum = hidden.broadcast_mul(&weights)?.sum(1)?;
        let mut pooled = sum.broadcast_div(&weights.sum(1)?.clamp(1e-9f32, f32::MAX)?)?;
        if self.normalize {
            let norm = pooled
                .sqr()?
                .sum_keepdim(1)?
                .sqrt()?
                .clamp(1e-12f32, f32::MAX)?;
            pooled = pooled.broadcast_div(&norm)?;
        }
        Ok(pooled
            .to_vec2::<f32>()?
            .into_iter()
            .map(|v| v.into_iter().map(f64::from).collect())
            .collect())
    }
}
