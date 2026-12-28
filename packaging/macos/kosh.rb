cask "kosh" do
  version "0.6.4"
  sha256 "b659397316e6732e27076eb89fa4389b40588ace83b5a6afb64ee7d70e1148fa"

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
