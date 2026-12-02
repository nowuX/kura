use std::{
    io,
    path::{Path, PathBuf},
    time::Duration,
};

use bytes::{Bytes, BytesMut};
use http::{Method, Request, StatusCode, header};
use http_body_util::{BodyExt, Full, Limited};
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use serde::Serialize;
use tokio::{net::UnixStream, time};

use super::{
    ClaimRequest, ClaimResponse, CodecResult, FailRequest, Job, LEASE_HEADER, PREVIEW_PART,
    RESULT_PART, THUMB_PART,
};
use crate::{config::WorkerToken, id::Id};

/// How long any request but a claim, which waits for work, may take.
const TIMEOUT: Duration = Duration::from_secs(60);
/// Room for the multipart framing of a result.
const FRAMING: usize = 1024;
/// Largest answer read: 64 jobs with the longest keys fit many times over.
const MAX_ANSWER: usize = 1024 * 1024;

/// A worker's side of the worker API, over `api`'s Unix socket. Each request
/// uses its own connection, so a dropped call leaves nothing open.
#[derive(Debug, Clone)]
pub struct WorkerClient {
    socket: PathBuf,
    token: WorkerToken,
}

/// Why a worker API call failed.
#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    /// `409`: the lease is no longer active; the worker discards its work.
    #[error("the lease is no longer active")]
    LeaseLost,
    /// Any other answer that is not a success.
    #[error("api answered {0}")]
    Status(StatusCode),
    /// `api` is down, or the connection was lost.
    #[error("cannot reach api: {0}")]
    Unreachable(#[source] io::Error),
    /// The answer is not what the worker API sends.
    #[error("malformed answer: {0}")]
    Malformed(#[from] serde_json::Error),
}

impl WorkerClient {
    /// A client for the socket at `socket`, with this worker kind's token.
    #[must_use]
    pub fn new(socket: &Path, token: WorkerToken) -> Self {
        Self {
            socket: socket.to_owned(),
            token,
        }
    }

    /// Asks for up to `request.slots` jobs, waiting until there is one. Drop
    /// the future to stop waiting.
    ///
    /// # Errors
    ///
    /// [`ClientError`]; `503` while `api` is stopping.
    pub async fn claim(&self, request: &ClaimRequest) -> Result<Vec<Job>, ClientError> {
        let body = json(request)?;
        let answer = self
            .call("/internal/v1/jobs/claim", None, JSON, body)
            .await?;
        Ok(serde_json::from_slice::<ClaimResponse>(&answer)?.jobs)
    }

    /// Extends the job's lease by its full length from now.
    ///
    /// # Errors
    ///
    /// [`ClientError`].
    pub async fn extend(&self, job: &Job) -> Result<(), ClientError> {
        self.report(job, "extend", JSON, Bytes::new()).await
    }

    /// Puts the job back in the queue at once, with no attempt counted.
    ///
    /// # Errors
    ///
    /// [`ClientError`].
    pub async fn release(&self, job: &Job) -> Result<(), ClientError> {
        self.report(job, "release", JSON, Bytes::new()).await
    }

    /// Reports that the job failed, which counts an attempt.
    ///
    /// # Errors
    ///
    /// [`ClientError`].
    pub async fn fail(&self, job: &Job, error: &str) -> Result<(), ClientError> {
        let body = json(&FailRequest {
            error: error.to_owned(),
        })?;
        self.report(job, "fail", JSON, body).await
    }

    /// Delivers a result; it is stored once this returns.
    ///
    /// # Errors
    ///
    /// [`ClientError`].
    pub async fn result(
        &self,
        job: &Job,
        result: &CodecResult,
        thumb: &[u8],
        preview: &[u8],
    ) -> Result<(), ClientError> {
        let boundary = format!("kura-{}", Id::generate());
        let payload = json(result)?;
        let parts = [
            (RESULT_PART, &payload[..]),
            (THUMB_PART, thumb),
            (PREVIEW_PART, preview),
        ];
        let mut body =
            BytesMut::with_capacity(payload.len() + thumb.len() + preview.len() + FRAMING);
        for (name, bytes) in parts {
            let head =
                format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n");
            body.extend_from_slice(head.as_bytes());
            body.extend_from_slice(bytes);
            body.extend_from_slice(b"\r\n");
        }
        body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
        let content_type = format!("multipart/form-data; boundary={boundary}");
        self.report(job, "result", &content_type, body.freeze())
            .await
    }

    async fn report(
        &self,
        job: &Job,
        action: &str,
        content_type: &str,
        body: Bytes,
    ) -> Result<(), ClientError> {
        let path = format!("/internal/v1/jobs/{}/{action}", job.id);
        let call = self.call(&path, Some(job), content_type, body);
        match time::timeout(TIMEOUT, call).await {
            Ok(answer) => answer.map(|_| ()),
            Err(elapsed) => Err(ClientError::Unreachable(elapsed.into())),
        }
    }

    async fn call(
        &self,
        path: &str,
        job: Option<&Job>,
        content_type: &str,
        body: Bytes,
    ) -> Result<Bytes, ClientError> {
        let mut request = Request::builder()
            .method(Method::POST)
            .uri(path)
            .header(header::HOST, "api")
            .header(header::CONTENT_TYPE, content_type)
            .header(
                header::AUTHORIZATION,
                format!("Bearer {}", self.token.as_str()),
            );
        if let Some(job) = job {
            request = request.header(LEASE_HEADER, job.lease.expose());
        }
        let request = request
            .body(Full::new(body))
            .map_err(|error| unreachable(io::Error::other(error)))?;
        let (status, answer) = self.exchange(request).await.map_err(unreachable)?;
        match status {
            StatusCode::CONFLICT => Err(ClientError::LeaseLost),
            status if status.is_success() => Ok(answer),
            status => Err(ClientError::Status(status)),
        }
    }

    async fn exchange(&self, request: Request<Full<Bytes>>) -> io::Result<(StatusCode, Bytes)> {
        let stream = UnixStream::connect(&self.socket).await?;
        let (mut sender, connection) = http1::handshake(TokioIo::new(stream))
            .await
            .map_err(io::Error::other)?;
        // Driven here rather than in a task: dropping this future closes the
        // connection. The sender goes with the answer, which ends it.
        let answer = async move {
            let response = sender
                .send_request(request)
                .await
                .map_err(io::Error::other)?;
            let status = response.status();
            let body = Limited::new(response.into_body(), MAX_ANSWER)
                .collect()
                .await
                .map_err(io::Error::other)?;
            Ok((status, body.to_bytes()))
        };
        let (answer, _) = tokio::join!(answer, connection);
        answer
    }
}

const JSON: &str = "application/json";

fn json(value: &impl Serialize) -> Result<Bytes, ClientError> {
    Ok(serde_json::to_vec(value)?.into())
}

fn unreachable(error: io::Error) -> ClientError {
    ClientError::Unreachable(error)
}
