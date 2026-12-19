class Audiotail < Formula
  desc "Stream the audio of selected macOS apps to stdout as PCM"
  homepage "https://github.com/malleroid/audiotail"
  url "@URL@"
  sha256 "@SHA256@"
  license "MIT"
  head "https://github.com/malleroid/audiotail.git", branch: "main"

  depends_on "rust" => :build
  depends_on macos: :sonoma

  def fetch
    system "cargo", "fetch", *std_cargo_fetch_args
  end

  def install
    system "cargo", "install", *std_cargo_args
  end

  test do
    assert_match "PID\tINPUT\tOUTPUT\tBUNDLE_ID\tPATH", shell_output("#{bin}/audiotail --list")

    (testpath/"config.toml").write "rate = \"fast\"\n"
    output = shell_output("#{bin}/audiotail --app com.example.none --config #{testpath}/config.toml 2>&1", 1)
    assert_match "invalid config file", output
    assert_match "expected u32", output
  end
end
