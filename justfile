set shell := ["bash", "-lc"]

root := justfile_directory()

default:
    @just --list

bootstrap:
    cargo fetch
    cd apps/macos && xcodegen generate

build: build-rust build-app

build-rust:
    cargo build --workspace

build-app:
    cd apps/macos && xcodegen generate
    cd apps/macos && xcodebuild -project VerlinPark.xcodeproj -scheme VerlinPark -configuration Debug -destination 'platform=macOS' -derivedDataPath build CODE_SIGNING_ALLOWED=NO build

run: build
    open apps/macos/build/Build/Products/Debug/VerlinPark.app

bundle: build
    scripts/bundle-daemon.sh

package:
    scripts/package-release.sh

cask:
    scripts/generate-homebrew-cask.sh

daemon:
    cargo run -p vp-daemon

cli *args:
    cargo run -q -p vp-cli -- {{args}}

test:
    cargo test --workspace
    cd apps/macos && xcodebuild -project VerlinPark.xcodeproj -scheme VerlinPark -configuration Debug -destination 'platform=macOS' -derivedDataPath build CODE_SIGNING_ALLOWED=NO test

fmt:
    cargo fmt --all
    ./scripts/swiftformat.sh format

lint:
    cargo fmt --all -- --check
    cargo clippy --workspace --all-targets -- -D warnings
    ./scripts/swiftformat.sh lint

clean:
    cargo clean
    rm -rf apps/macos/build
    @if [ -f apps/macos/VerlinPark.xcodeproj/project.xcworkspace/xcshareddata/swiftpm/Package.resolved ]; then \
      lockfile="$(mktemp)"; \
      cp apps/macos/VerlinPark.xcodeproj/project.xcworkspace/xcshareddata/swiftpm/Package.resolved "$lockfile"; \
      rm -rf apps/macos/VerlinPark.xcodeproj; \
      mkdir -p apps/macos/VerlinPark.xcodeproj/project.xcworkspace/xcshareddata/swiftpm; \
      mv "$lockfile" apps/macos/VerlinPark.xcodeproj/project.xcworkspace/xcshareddata/swiftpm/Package.resolved; \
    else \
      rm -rf apps/macos/VerlinPark.xcodeproj; \
    fi

release-preflight:
    ./scripts/release-preflight.sh full

backup-drill:
    ./scripts/backup-restore-drill.sh

verify-dmg:
    ./scripts/verify-dmg.sh
