cask "kosh" do
  version "0.6.2"
  sha256 "8421f64f55ca4fcd0c27eb569f875ac2a432fdb840fad64b3f4e9ac7f0bcb59c"

  url "https://github.com/koshdb/kosh/releases/download/v#{version}/Kosh-#{version}-universal.dmg"
  name "Kosh"
  desc "Native GPU-accelerated multi-database IDE built with Rust and GPUI"
  homepage "https://kosh.cc.cd/"

  livecheck do
    url :url
    strategy :github_latest
  end

  depends_on :macos

  app "Kosh.app"
  binary "#{appdir}/Kosh.app/Contents/MacOS/kosh"

  zap trash: [
    "~/Library/Application Support/cd.cc.kosh.Kosh",
    "~/Library/Application Support/cd.kosh.Kosh",
    "~/Library/Caches/cd.cc.kosh.Kosh",
    "~/Library/Preferences/cd.cc.kosh.Kosh.plist",
    "~/Library/Saved Application State/cd.cc.kosh.Kosh.savedState",
  ]
end
