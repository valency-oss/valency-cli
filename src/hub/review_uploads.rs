use uuid::Uuid;

use super::reviews::{CollectionId, ReviewUploadId, UploadedReviewId};
use super::wire;

impl CollectionId {
    /// An id, or the address of the collection's page: `/saved/ID`, or `/collections/ID` once
    /// it's published.
    pub fn parse(raw: &str) -> Result<CollectionId, String> {
        let raw = raw.trim();
        if let Ok(id) = Uuid::try_parse(raw) {
            return Ok(CollectionId(id));
        }
        let url = url::Url::parse(raw)
            .ok()
            .filter(|url| matches!(url.scheme(), "http" | "https"));
        let Some(url) = url else {
            return Err("give the collection's id, or the address of its page on Hub".into());
        };
        let mut path = url.path_segments().into_iter().flatten();
        match (path.next(), path.next().map(Uuid::try_parse)) {
            (Some("saved" | "collections"), Some(Ok(id))) => Ok(CollectionId(id)),
            _ => Err(
                "that address has no collection id in it. Open the collection from your own \
                 collections on Hub, whose address ends in /saved/ and the id"
                    .into(),
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ReviewUpload {
    pub id: ReviewUploadId,
    pub collection: CollectionId,
    pub collection_name: String,
    pub created_at: jiff::Timestamp,
    pub review_count: i64,
    pub uploaded_by_you: bool,
}

impl From<wire::ReviewUploadV1> for ReviewUpload {
    fn from(w: wire::ReviewUploadV1) -> Self {
        ReviewUpload {
            id: ReviewUploadId(w.id),
            collection: CollectionId(w.collection.id),
            collection_name: w.collection.name,
            created_at: w.created_at,
            review_count: w.reviews,
            uploaded_by_you: w.uploaded_by_you,
        }
    }
}

/// One request's review files, within what Hub takes in one.
#[derive(Debug, Clone)]
pub struct ReviewFileBatch {
    files: Vec<wire::ReviewFileV1>,
    body_bytes: usize,
}

impl ReviewFileBatch {
    const MAX_FILES: usize = 50;
    const MAX_BODY_BYTES: usize = 2_400_000;

    pub fn new() -> Self {
        ReviewFileBatch {
            files: Vec::new(),
            body_bytes: r#"{"files":[]}"#.len(),
        }
    }

    /// Whether the file was added. A full batch, or one the file would take over the limit once
    /// it's escaped as JSON, stays as it was.
    pub fn add(&mut self, name: &str, content: &str) -> bool {
        let file = wire::ReviewFileV1 {
            name: name.to_owned(),
            content: content.to_owned(),
        };
        let bytes = serde_json::to_vec(&file).expect("strings serialize").len() + ",".len();
        if self.files.len() == Self::MAX_FILES || self.body_bytes + bytes > Self::MAX_BODY_BYTES {
            return false;
        }
        self.body_bytes += bytes;
        self.files.push(file);
        true
    }

    pub fn len(&self) -> usize {
        self.files.len()
    }

    pub(super) fn body(&self) -> wire::ReviewFilesV1 {
        wire::ReviewFilesV1 {
            files: self.files.clone(),
        }
    }

    pub(super) fn outcomes(
        &self,
        answer: wire::ReviewFilesResultV1,
    ) -> Result<Vec<ReviewFileOutcome>, &'static str> {
        let sent = self.files.iter().map(|file| &file.name);
        if !sent.eq(answer.results.iter().map(|result| &result.name)) {
            return Err("the answer names other files");
        }
        answer
            .results
            .into_iter()
            .map(ReviewFileOutcome::try_from)
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum ReviewFileOutcome {
    Stored(UploadedReview),
    AlreadyUploaded(UploadedReview),
    Refused(ReviewFileRefusal),
}

#[derive(Debug, Clone, PartialEq)]
pub struct UploadedReview {
    pub id: UploadedReviewId,
    pub paper_title: Option<String>,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ReviewFileRefusal {
    pub code: String,
    pub message: String,
    /// Where in the file, as a JSON path.
    pub path: Option<String>,
}

impl TryFrom<wire::ReviewFileResultV1> for ReviewFileOutcome {
    type Error = &'static str;

    fn try_from(w: wire::ReviewFileResultV1) -> Result<Self, Self::Error> {
        use wire::ReviewFileResultV1Outcome as O;
        let review = w.review.map(|review| UploadedReview {
            id: UploadedReviewId(review.id),
            paper_title: review.paper_title,
            url: review.url,
        });
        match (w.outcome, review, w.error) {
            (O::Stored, Some(review), _) => Ok(ReviewFileOutcome::Stored(review)),
            (O::AlreadyUploaded, Some(review), _) => Ok(ReviewFileOutcome::AlreadyUploaded(review)),
            (O::Refused, _, Some(error)) => Ok(ReviewFileOutcome::Refused(ReviewFileRefusal {
                code: error.code,
                message: error.message,
                path: error.path,
            })),
            _ => Err("a file's answer is neither its review nor a reason"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "3e2d1c0b-9a8f-4e7d-8c6b-5a4f3e2d1c0b";

    #[test]
    fn a_collection_is_its_id_or_its_pages_address() {
        for good in [
            ID.to_owned(),
            format!(" {ID}\n"),
            format!("https://hub.valency.io/saved/{ID}"),
            format!("https://hub.valency.io/saved/{ID}?src=invite#papers"),
            format!("https://hub.valency.io/collections/{ID}/"),
            format!("http://localhost:3000/collections/{ID}?q=heat"),
        ] {
            assert_eq!(
                CollectionId::parse(&good).map(|id| id.to_string()),
                Ok(ID.to_owned()),
                "{good}"
            );
        }
        for bad in [
            "",
            "Reading group",
            "https://hub.valency.io/saved/all",
            "https://hub.valency.io/collections/reading-group",
            "https://hub.valency.io/collections",
            &format!("https://hub.valency.io/works/{ID}"),
            &format!("file:///saved/{ID}"),
        ] {
            assert!(CollectionId::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_batch_counts_the_body_as_it_is_sent() {
        let quotes = "\"".repeat(999_990);
        let mut batch = ReviewFileBatch::new();
        assert!(batch.add("a.json", &quotes));
        assert!(!batch.add("b.json", &quotes), "each quote is sent as two");
        assert!(batch.add("é \"b\".json", "{\n\t\"text\": \"\u{1}é\"\n}"));

        let sent = serde_json::to_vec(&batch.body()).unwrap().len();
        assert_eq!(batch.len(), 2);
        assert_eq!(batch.body_bytes, sent + 1, "one comma more than the body");
    }

    #[test]
    fn a_batch_takes_fifty_files() {
        let mut batch = ReviewFileBatch::new();
        let added = (0..60).filter(|_| batch.add("a.json", "{}")).count();
        assert_eq!((added, batch.len()), (50, 50));
    }
}
