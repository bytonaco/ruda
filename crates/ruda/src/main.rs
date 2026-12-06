use anyhow::Result;
use ruda_capture as _;
use ruda_codec as _;
use ruda_media as _;
use ruda_room as _;
use ruda_transport as _;

fn banner() -> String {
    format!(
        "ruda (protocol v{}.{})",
        ruda_proto::PROTO.major,
        ruda_proto::PROTO.minor
    )
}

fn main() -> Result<()> {
    println!("{}", banner());
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn banner_names_protocol_version() {
        assert_eq!(super::banner(), "ruda (protocol v1.0)");
    }
}
