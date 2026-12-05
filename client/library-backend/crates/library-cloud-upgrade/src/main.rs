//! Validate offline cloud conversions against the exact current client codec.
use library_replica::storage;
use serde_json::Value;
use std::{
    env,
    error::Error,
    fs::{self, File, OpenOptions},
    io::{self, BufRead, BufReader, BufWriter, Write},
    path::PathBuf,
};

fn invalid(message: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_string())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unhex(value: &str) -> Result<Vec<u8>, io::Error> {
    if value.len() % 2 != 0 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(invalid("invalid hexadecimal payload"));
    }
    (0..value.len()).step_by(2).map(|offset| u8::from_str_radix(&value[offset..offset + 2], 16).map_err(invalid)).collect()
}

fn main() -> Result<(), Box<dyn Error>> {
    let args = env::args().skip(1).collect::<Vec<_>>();
    let [input, output] = args.as_slice() else {
        return Err(invalid("usage: library-cloud-upgrade INPUT.jsonl OUTPUT.jsonl").into());
    };
    let output = PathBuf::from(output);
    if output.exists() {
        return Err(invalid("output already exists").into());
    }
    let temporary = output.with_extension("validating");
    let mut writer = BufWriter::new(OpenOptions::new().write(true).create_new(true).open(&temporary)?);
    let mut count = 0;
    for line in BufReader::new(File::open(input)?).lines() {
        let mut row: Value = serde_json::from_str(&line?)?;
        let bytes = unhex(row["value"].as_str().ok_or_else(|| invalid("missing payload"))?)?;
        let value = storage::decode(&bytes).map_err(|error| invalid(format!("{}/{}/{}: {error}", row["library_id"], row["kind"], row["server_seq"])))?;
        let address = value.address();
        if row["kind"] != address.kind
            || row["entity_key"] != hex(address.entity_key.as_bytes())
            || row["entity_subkey"] != address.entity_subkey
            || row["content_hash"] != value.book().map(|book| Value::String(hex(book.as_bytes()))).unwrap_or(Value::Null)
            || row["version_rank"].as_u64() != Some(u64::from(u8::from(value.conflict_rank())))
        {
            return Err(invalid(format!("stored identity or conflict rank differs at revision {}", row["server_seq"])).into());
        }
        let canonical = storage::encode(&value)?;
        if storage::decode(&canonical)? != value {
            return Err(invalid("current codec roundtrip changed the value").into());
        }
        row["value"] = hex(&canonical).into();
        serde_json::to_writer(&mut writer, &row)?;
        writer.write_all(b"\n")?;
        count += 1;
    }
    writer.flush()?;
    writer.get_ref().sync_all()?;
    fs::rename(temporary, output)?;
    println!("Validated and canonicalized {count} records with storage version {}", storage::VERSION);
    Ok(())
}
