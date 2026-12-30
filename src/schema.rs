use anyhow::{Context, Result, anyhow};
use std::path::Path;
use tantivy::schema::{
    Field, IndexRecordOption, STORED, STRING, Schema, TEXT, TantivyDocument, TextFieldIndexing,
    TextOptions,
};
use tantivy::{Index, Term};

pub const INDEX_DIR: &str = "tantivy";

#[derive(Debug, Clone, Copy)]
pub struct Fields {
    pub path: Field,
    pub name: Field,
    /// Full tokenized path (to search by directory name).
    pub path_terms: Field,
    pub content: Field,
    pub ext: Field,
    pub size: Field,
    pub mtime: Field,
}

pub fn build_schema() -> Schema {
    let mut b = Schema::builder();
    // Store only path/name/size/mtime; content is NOT stored (compact index).
    let path = b.add_text_field("path", STRING | STORED);
    let name = b.add_text_field("name", TEXT | STORED);
    let path_terms = b.add_text_field("path_terms", TEXT);
    let content_indexing = TextFieldIndexing::default()
        .set_tokenizer("default")
        .set_index_option(IndexRecordOption::WithFreqsAndPositions);
    let content_opts = TextOptions::default().set_indexing_options(content_indexing);
    let content = b.add_text_field("content", content_opts);
    let ext = b.add_text_field("ext", STRING);
    let size = b.add_u64_field("size", STORED);
    let mtime = b.add_i64_field("mtime", STORED);
    let _ = (path, name, path_terms, content, ext, size, mtime);
    b.build()
}

pub fn fields_from_schema(schema: &Schema) -> Result<Fields> {
    let get = |n: &str| {
        schema.get_field(n).map_err(|_| {
            anyhow!(
                "field `{n}` missing from index schema (run `rbaloo purge --yes` and `rbaloo scan`)"
            )
        })
    };
    Ok(Fields {
        path: get("path")?,
        name: get("name")?,
        path_terms: get("path_terms")?,
        content: get("content")?,
        ext: get("ext")?,
        size: get("size")?,
        mtime: get("mtime")?,
    })
}

pub fn open_or_create_index(db_dir: &Path) -> Result<(Index, Fields)> {
    let dir = db_dir.join(INDEX_DIR);
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let index = if dir.join("meta.json").exists() {
        Index::open_in_dir(&dir).with_context(|| format!("opening index {}", dir.display()))?
    } else {
        Index::create_in_dir(&dir, build_schema())
            .with_context(|| format!("creating index {}", dir.display()))?
    };
    let fields = fields_from_schema(&index.schema())?;
    Ok((index, fields))
}

#[allow(clippy::too_many_arguments)]
pub fn make_doc(
    fields: &Fields,
    path: &str,
    name: &str,
    ext: Option<&str>,
    content: Option<&str>,
    size: u64,
    mtime_ns: i64,
) -> TantivyDocument {
    let mut doc = TantivyDocument::new();
    doc.add_text(fields.path, path);
    doc.add_text(fields.name, name);
    doc.add_text(fields.path_terms, path);
    if let Some(ext) = ext
        && !ext.is_empty()
    {
        doc.add_text(fields.ext, ext.to_ascii_lowercase());
    }
    if let Some(content) = content {
        // Keep the document within sane limits even for large texts.
        let capped = if content.len() > 1_500_000 {
            let mut end = 1_500_000;
            while end > 0 && !content.is_char_boundary(end) {
                end -= 1;
            }
            &content[..end]
        } else {
            content
        };
        doc.add_text(fields.content, capped);
    }
    doc.add_u64(fields.size, size);
    doc.add_i64(fields.mtime, mtime_ns);
    doc
}

pub fn delete_path_term(fields: &Fields, path: &str) -> Term {
    Term::from_field_text(fields.path, path)
}
