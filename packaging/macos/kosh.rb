cask "kosh" do
  version "0.5.7"
  sha256 "7b475b765867e1a453677c667b0da3b0f1a98d105756e8c9f6caa3ff5b60bb47"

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
