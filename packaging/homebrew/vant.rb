cask "vant" do
  version "0.1.0"
  sha256 :no_check

  url "https://github.com/John-Varghese-EH/Vant/releases/download/v#{version}/Vant_#{version}_universal.dmg"
  name "Vant"
  desc "Encrypted P2P Distributed GPU and AI Compute Mesh by John Varghese (J0X)"
  homepage "https://github.com/John-Varghese-EH/Vant"

  livecheck do
    url :url
    strategy :github_latest
  end

  depends_on macos: ">= :monterey"

  app "Vant.app"

  zap trash: [
    "~/Library/Application Support/com.vant.app",
    "~/Library/Caches/com.vant.app",
    "~/Library/Preferences/com.vant.app.plist",
    "~/Library/Saved Application State/com.vant.app.savedState",
  ]
end
