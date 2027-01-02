fn main() -> anyhow::Result<()> {
  ssh_channels_hub::cli_main(env!("CARGO_BIN_NAME"))
}
