//! Captures never drain Chart buffers. Rows cross a bounded channel as raw values.
use super::*;
use crate::model::ScalarType;
use artifact::integer;
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    io::{self, Write},
    path::Path,
    sync::mpsc::{SyncSender, TrySendError, sync_channel},
};
const MAX_ROWS: u64 = 250_000;
const MAX_CELLS: u64 = 1_000_000;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub session_id: String,
    pub state_token: String,
    pub operation_id: String,
    pub output_path: String,
    pub symbols: Vec<String>,
    pub duration_ms: u64,
    pub interval_us: u64,
    pub start_mode: String,
    pub stop_ref: Option<String>,
}
fn names(v: &[String]) -> bool {
    (1..=16).contains(&v.len())
        && v.iter().all(|n| (1..=512).contains(&n.len()))
        && v.iter().collect::<HashSet<_>>().len() == v.len()
}
impl Request {
    pub fn validate(&self, current: Option<String>) -> Result<()> {
        files::Kind::Csv.validate(&self.output_path)?;
        if !names(&self.symbols)
            || !(1..=600_000).contains(&self.duration_ms)
            || !(1..=10_000_000).contains(&self.interval_us)
        {
            return Err("invalid_argument");
        }
        let count = (self.duration_ms * 1000).div_ceil(self.interval_us);
        if count > MAX_ROWS || count * self.symbols.len() as u64 > MAX_CELLS {
            return Err("capture_too_large");
        }
        match self.start_mode.as_str() {
            "resume" if self.stop_ref.is_some() && current == self.stop_ref => Ok(()),
            "resume" => Err("stale_stop"),
            "running" if self.stop_ref.is_none() => Ok(()),
            _ => Err("invalid_argument"),
        }
    }
}
struct Row {
    us: u64,
    values: Vec<Value>,
}
struct Table {
    columns: Vec<String>,
    rows: Vec<Row>,
    elapsed: u64,
}
fn numeric(s: &str) -> Result<Value> {
    let s = s.trim();
    if s.is_empty() {
        return Ok(Value::Null);
    }
    if let Ok(n) = s.parse::<i128>() {
        if !(i64::MIN as i128..=u64::MAX as i128).contains(&n) {
            return Err("invalid_number");
        }
        return Ok(if n.abs() > 9_007_199_254_740_991 {
            json!(n.to_string())
        } else {
            json!(n as i64)
        });
    }
    Ok(json!(s.parse::<f64>().map_err(|_| "invalid_number")?))
}
impl Table {
    fn parse(bytes: &[u8], from_recording: bool) -> Result<Self> {
        let mut r = csv::Reader::from_reader(bytes);
        let header = r.headers().map_err(|_| "invalid_csv")?;
        if header.get(0) != Some("timestamp") || header.len() < 2 || header.len() > 257 {
            return Err("invalid_header");
        }
        let columns: Vec<_> = header.iter().skip(1).map(String::from).collect();
        if columns.iter().collect::<HashSet<_>>().len() != columns.len() {
            return Err("ambiguous_column");
        }
        if columns.iter().any(|c| c.is_empty() || c.len() > 512) {
            return Err("invalid_header");
        }
        let mut rows = Vec::new();
        // Our clock starts at capture start. A preexisting Chart log may have
        // been opened long after the start of sampling, so use its first row.
        let mut first = from_recording.then_some(0);
        let mut elapsed = 0;
        for line in r.records() {
            let line = line.map_err(|_| "invalid_csv")?;
            let t = line[0].parse::<f64>().map_err(|_| "invalid_time")?;
            if !t.is_finite() || !(0.0..=1.0e10).contains(&t) {
                return Err("invalid_time");
            }
            let t = (t * 1e6).round() as u64;
            let us = t
                .checked_sub(*first.get_or_insert(t))
                .filter(|us| *us >= elapsed)
                .ok_or("time_reset")?;
            elapsed = us;
            if rows.len() as u64 >= MAX_ROWS
                || (rows.len() + 1) * columns.len() > MAX_CELLS as usize
            {
                return Err("csv_too_large");
            }
            rows.push(Row {
                us,
                values: line.iter().skip(1).map(numeric).collect::<Result<_>>()?,
            });
        }
        Ok(Self {
            columns,
            rows,
            elapsed,
        })
    }

    fn window(&self, a: &Value, quality: &str) -> Result<Value> {
        let start = a["start_ms"]
            .as_u64()
            .and_then(|n| n.checked_mul(1000))
            .ok_or("invalid_window")?;
        let end = a["end_ms"]
            .as_u64()
            .and_then(|n| n.checked_mul(1000))
            .filter(|n| *n > start)
            .ok_or("invalid_window")?;
        let cols: Vec<String> = match a.get("columns") {
            None => self.columns.clone(),
            Some(v) => serde_json::from_value(v.clone()).map_err(|_| "invalid_columns")?,
        };
        if !names(&cols) {
            return Err("invalid_columns");
        }
        let indices: Vec<usize> = cols
            .iter()
            .map(|n| {
                self.columns
                    .iter()
                    .position(|v| n == v)
                    .ok_or("unknown_column")
            })
            .collect::<Result<_>>()?;
        let range = &self.rows[self.rows.partition_point(|r| r.us < start)
            ..self.rows.partition_point(|r| r.us < end)];
        let gap = range.windows(2).map(|w| w[1].us - w[0].us).max();
        let hz = range
            .first()
            .zip(range.last())
            .filter(|(x, y)| y.us > x.us)
            .map(|(x, y)| (range.len() - 1) as f64 * 1e6 / (y.us - x.us) as f64);
        let mut warnings = vec![];
        if range.is_empty() {
            warnings.push("empty_window")
        }
        if end > self.elapsed {
            warnings.push("incomplete_coverage")
        }
        if quality != "complete" {
            warnings.push(quality)
        }
        let mut out = json!({
            "mode":a["mode"],"quality":quality,"window_rows":range.len(),
            "actual_hz":hz,"max_gap_us":gap,"columns":cols,"warnings":warnings
        });
        match a["mode"].as_str() {
            Some("rows") => {
                let offset = uint(a, "offset", 0, u64::MAX)? as usize;
                let limit = uint(a, "limit", 200, 1000)? as usize;
                if limit == 0 {
                    return Err("invalid_argument");
                }
                let mut page = Vec::new();
                let mut remaining = 180_000;
                for row in range.iter().skip(offset).take(limit) {
                    let v = json!({"t_us":row.us,"values":indices.iter().map(|&i|&row.values[i]).collect::<Vec<_>>()});
                    let len = v.to_string().len() + 1;
                    if len > remaining {
                        break;
                    }
                    remaining -= len;
                    page.push(v)
                }
                let next = offset + page.len();
                out["next_offset"] = json!((next < range.len()).then_some(next));
                out["rows"] = Value::Array(page)
            }
            Some("summary") if a.get("offset").is_none() && a.get("limit").is_none() => {
                out["stats"] = Value::Array(indices.into_iter().map(|i| stats(range, i)).collect())
            }
            _ => return Err("invalid_mode"),
        }
        Ok(out)
    }
}
fn stats(rows: &[Row], index: usize) -> Value {
    let mut count = 0usize;
    let (mut mean, mut rms) = (0.0f64, 0.0f64);
    let (mut min, mut max) = (Value::Null, Value::Null);
    let number = |v: &Value| v.as_f64().or_else(|| v.as_str()?.parse::<f64>().ok());
    let compare = |a: &Value, b: &Value| match (
        a.to_string().trim_matches('"').parse::<i128>(),
        b.to_string().trim_matches('"').parse::<i128>(),
    ) {
        (Ok(x), Ok(y)) => x.cmp(&y),
        _ => number(a).unwrap().total_cmp(&number(b).unwrap()),
    };
    for row in rows {
        let v = &row.values[index];
        let Some(x) = number(v) else { continue };
        count += 1;
        if min.is_null() || compare(v, &min).is_lt() {
            min = v.clone()
        }
        if max.is_null() || compare(v, &max).is_gt() {
            max = v.clone()
        }
        let n = count as f64;
        mean = mean * ((n - 1.0) / n) + x / n;
        rms = (rms * ((n - 1.0) / n).sqrt()).hypot(x / n.sqrt());
    }
    json!({"count":count,"missing":rows.len()-count,"min":min,"max":max,"mean":(count>0).then_some(mean),"rms":(count>0).then_some(rms)})
}
impl Controller {
    pub(super) fn read_csv(&self, args: &Value) -> Result<Value> {
        keys(
            args,
            &[
                "path", "start_ms", "end_ms", "columns", "mode", "offset", "limit",
            ],
        )?;
        let path = args["path"].as_str().ok_or("invalid_argument")?;
        let file = Path::new(path);
        let recording = {
            let s = self.state.lock().unwrap();
            if let Some(id) = &s.active
                && s.records[id].args["output_path"]
                    .as_str()
                    .is_some_and(|p| Path::new(p) == file)
            {
                return Err("recording_active");
            }
            // Only the most recent capture at this path can establish provenance.
            // Never associate an edited file with the previous firmware.
            s.audit
                .iter()
                .rev()
                .map(|id| &s.records[id].result)
                .find(|r| {
                    r["csv"]["path"]
                        .as_str()
                        .is_some_and(|p| Path::new(p) == file)
                })
                .cloned()
        };
        let bytes = files::Kind::Csv.read(path)?;
        let hash = format!("{:x}", Sha256::digest(&bytes));
        let recording = recording.filter(|r| r["csv"]["sha256"] == hash);
        let mut table = Table::parse(&bytes, recording.is_some())?;
        let quality = match &recording {
            Some(r) => {
                table.elapsed = r["csv"]["elapsed_us"].as_u64().unwrap_or(table.elapsed);
                if r["status"] == "recorded" {
                    "complete"
                } else {
                    "partial"
                }
            }
            None => "unverified",
        };
        let mut out = table.window(args, quality)?;
        out["sha256"] = json!(hash);
        if let Some(recording) = recording {
            out["artifact_sha256"] = recording["artifact_sha256"].clone();
        }
        Ok(out)
    }
}

// Hash what the CSV encoder actually writes, including quoting and line endings.
// The worker retains only the final digest and counts, never a second copy of the rows.
struct CsvFile {
    file: std::fs::File,
    hash: Sha256,
}

impl Write for CsvFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.file.write(buf)?;
        self.hash.update(&buf[..n]);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

struct Written {
    rows: u64,
    missing: u64,
    sha256: String,
}

type Packet = (u64, Vec<[u8; 8]>);
pub struct Writer {
    tx: SyncSender<Packet>,
    path: String,
    thread: std::thread::JoinHandle<Result<Written>>,
    dropped: u64,
}
impl Writer {
    pub fn open(req: &Request, types: Vec<ScalarType>) -> Result<Self> {
        let mut w = csv::Writer::from_writer(CsvFile {
            file: files::create_csv(&req.output_path)?,
            hash: Sha256::new(),
        });
        w.write_record(std::iter::once("timestamp").chain(req.symbols.iter().map(String::as_str)))
            .map_err(|_| "write_failed")?;
        w.flush().map_err(|_| "write_failed")?;
        let (tx, rx) = sync_channel::<Packet>(256);
        let thread = std::thread::Builder::new()
            .name("mcp-csv".into())
            .spawn(move || {
                let mut rows = 0;
                let mut missing = 0;
                for (us, raw) in rx {
                    let mut fields = vec![format!("{}.{:06}", us / 1_000_000, us % 1_000_000)];
                    for (&ty, data) in types.iter().zip(raw) {
                        let text = if let Some(n) = integer(ty, data) {
                            n.to_string()
                        } else {
                            let x = ty.decode_le_f64(&data);
                            if x.is_finite() {
                                format!("{x:e}")
                            } else {
                                missing += 1;
                                String::new()
                            }
                        };
                        fields.push(text);
                    }
                    w.write_record(fields).map_err(|_| "write_failed")?;
                    rows += 1;
                }
                let out = w.into_inner().map_err(|_| "write_failed")?;
                out.file.sync_all().map_err(|_| "write_failed")?;
                Ok(Written {
                    rows,
                    missing,
                    sha256: format!("{:x}", out.hash.finalize()),
                })
            })
            .map_err(|_| "writer_unavailable")?;
        Ok(Self {
            path: req.output_path.clone(),
            thread,
            tx,
            dropped: 0,
        })
    }
    pub fn push(&mut self, us: u64, values: Vec<[u8; 8]>) -> Result<()> {
        match self.tx.try_send((us, values)) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => self.dropped += 1,
            Err(_) => return Err("write_failed"),
        }
        Ok(())
    }
    pub fn finish(self, elapsed: u64, missed: u64, reason: Option<&str>) -> Result<Value> {
        drop(self.tx);
        let Written {
            rows,
            missing,
            sha256,
        } = self.thread.join().map_err(|_| "writer_failed")??;
        let reason = reason.or_else(|| {
            (self.dropped + missed + missing > 0 || rows == 0).then_some("incomplete_capture")
        });
        let status = match reason {
            None => "recorded",
            Some("cancelled") => "cancelled",
            _ => "inconclusive",
        };
        let mut result = json!({
            "status":status, "phase":"capture",
            "csv":{
                "path":self.path, "sha256":sha256, "elapsed_us":elapsed,
                "rows":rows, "missed_intervals":missed, "missing_values":missing,
                "dropped_rows":self.dropped
            }
        });
        if let Some(code) = reason {
            result["error_code"] = json!(code)
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn quoted_sparse_chart_pages_and_half_open_window_statistics() {
        let t=Table::parse(b"timestamp,\"signal,x\",y\r\n2.000000,3,18446744073709551615\r\n2.001000,4,18446744073709551614\r\n2.002000,,2\r\n2.003000,6,4\r\n", false).unwrap();
        let mut a =
            json!({"mode":"rows","columns":["y","signal,x"],"start_ms":0,"end_ms":3,"limit":2});
        let p = t.window(&a, "unverified").unwrap();
        assert_eq!(p["quality"], "unverified");
        assert_eq!(p["window_rows"], 3);
        assert_eq!(p["next_offset"], 2);
        assert_eq!(p["rows"][0]["values"][0], "18446744073709551615");
        a["offset"] = json!(2);
        let p = t.window(&a, "unverified").unwrap();
        assert_eq!(p["rows"][0]["t_us"], 2000);
        assert!(p["rows"][0]["values"][1].is_null());
        assert!(p["next_offset"].is_null());
        let p = t
            .window(
                &json!({"mode":"summary","start_ms":0,"end_ms":3}),
                "unverified",
            )
            .unwrap();
        assert_eq!(p["actual_hz"], 1000.0);
        assert_eq!(p["max_gap_us"], 1000);
        assert_eq!(p["stats"][0]["count"], 2);
        assert_eq!(p["stats"][0]["missing"], 1);
        assert_eq!(p["stats"][0]["mean"], 3.5);
        assert!((p["stats"][0]["rms"].as_f64().unwrap() - 12.5_f64.sqrt()).abs() < 1e-10);
        assert_eq!(p["stats"][1]["max"], "18446744073709551615");
        let p = t
            .window(
                &json!({"mode":"summary","start_ms":3,"end_ms":4}),
                "unverified",
            )
            .unwrap();
        assert_eq!(p["window_rows"], 1);
        assert!(p["actual_hz"].is_null());
        let p = t
            .window(
                &json!({"mode":"summary","start_ms":8,"end_ms":10}),
                "unverified",
            )
            .unwrap();
        assert!(p["stats"][0]["mean"].is_null());
        assert_eq!(p["window_rows"], 0);
    }
    #[test]
    fn rejects_ambiguous_columns_invalid_time_and_invalid_windows() {
        assert_eq!(
            Table::parse(b"timestamp,x,x\n1,1,2", false).err(),
            Some("ambiguous_column")
        );
        assert_eq!(
            Table::parse(b"timestamp,x\n1,1\n0,1", false).err(),
            Some("time_reset")
        );
        let t = Table::parse(b"timestamp,x\n1,1\n1,2", false).unwrap();
        assert!(
            t.window(
                &json!({"mode":"summary","start_ms":0,"end_ms":1}),
                "unverified"
            )
            .unwrap()["actual_hz"]
                .is_null()
        );
        for a in [
            json!({"mode":"rows","start_ms":1,"end_ms":1}),
            json!({"mode":"summary","start_ms":0,"end_ms":1,"offset":0}),
            json!({"mode":"summary","start_ms":0,"end_ms":1,"columns":["y"]}),
        ] {
            assert!(t.window(&a, "unverified").is_err())
        }
    }
}
