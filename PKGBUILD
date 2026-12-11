# Maintainer: neko
pkgname=dscontrol
pkgver=0.1.0
pkgrel=7
pkgdesc="Zero-latency passive energy-saving daemon for DualShock 4 controllers"
arch=('x86_64' 'aarch64')
license=('MIT')
depends=('glibc' 'systemd' 'bluez')
optdepends=('bluez-utils: bluetoothctl disconnect fallback')
makedepends=('rust')
backup=('etc/dscontrol/config.conf')
install=contrib/dscontrol.install
options=('!debug')

build() {
    export CARGO_TARGET_DIR="$srcdir/target"
    cargo build --release --offline --manifest-path="$startdir/Cargo.toml"
}

check() {
    export CARGO_TARGET_DIR="$srcdir/target"
    cargo test --offline --manifest-path="$startdir/Cargo.toml"
}

package() {
    install -Dm755 "$srcdir/target/release/dscontrol" \
        "$pkgdir/usr/bin/dscontrol"
    install -Dm644 "$startdir/contrib/config.example.conf" \
        "$pkgdir/etc/dscontrol/config.conf"
    install -Dm644 "$startdir/contrib/99-dscontrol.rules" \
        "$pkgdir/usr/lib/udev/rules.d/99-dscontrol.rules"

    install -Dm644 "$startdir/contrib/dscontrol.service" \
        "$pkgdir/usr/lib/systemd/user/dscontrol.service"
    sed -i 's|^ExecStart=.*|ExecStart=/usr/bin/dscontrol|' \
        "$pkgdir/usr/lib/systemd/user/dscontrol.service"

    install -Dm644 "$startdir/README.md" \
        "$pkgdir/usr/share/doc/$pkgname/README.md"
    install -Dm644 "$startdir/contrib/config.example.conf" \
        "$pkgdir/usr/share/doc/$pkgname/config.example.conf"
}
