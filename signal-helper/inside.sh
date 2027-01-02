#!/bin/sh
# Runs in the container (build.sh): Signal's own library first, then the program around it.
set -e
os=$1
commit=$(cat libsignal.commit)
export CARGO_HOME=/cache/cargo RUSTUP_HOME=/cache/rustup GOPATH=/cache/go GOCACHE=/cache/gocache CARGO_BUILD_JOBS=$JOBS
export PATH=/usr/local/cargo/bin:$PATH GOFLAGS="-buildvcs=false -p=$JOBS" CGO_ENABLED=1
w=x86_64-w64-mingw32
if [ "$os" = windows ]; then target=x86_64-pc-windows-gnu; else target=x86_64-unknown-linux-gnu; fi
lib=/cache/lib/$commit/$target
# The names Tauri looks for (tauri.programs.conf.json): it says msvc for any Windows.
if [ ! -s $lib/done ]; then
  ls=/cache/libsignal
  if [ ! -d $ls/.git ]; then
    git init -q $ls && git -C $ls remote add origin https://github.com/signalapp/libsignal.git
  fi
  [ "$(git -C $ls rev-parse HEAD 2>/dev/null)" = "$commit" ] || { git -C $ls fetch -q --depth 1 origin "$commit" && git -C $ls checkout -q FETCH_HEAD; }
  cd $ls
  tc=$(cat rust-toolchain)
  rustup toolchain install "$tc" --profile minimal 2>&1 | tail -3
  export RUSTFLAGS="-Ctarget-feature=-crt-static"
  if [ "$os" = windows ]; then
    rustup target add --toolchain "$tc" $target 2>&1 | tail -3
    export CC_x86_64_pc_windows_gnu=$w-gcc-posix CXX_x86_64_pc_windows_gnu=$w-g++-posix AR_x86_64_pc_windows_gnu=$w-ar
    export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=$w-gcc-posix
    export BINDGEN_EXTRA_CLANG_ARGS_x86_64_pc_windows_gnu="--sysroot=/usr/$w -I/usr/$w/include"
    export CMAKE_GENERATOR=Ninja
    # BoringSSL calls P-256 assembly here that it only builds for ELF and Apple; newer ones have this condition too.
    cargo fetch -q --locked
    h=$(find $CARGO_HOME -path '*boringssl/third_party/fiat/p256_64.h' | head -1)
    sed -i 's/^#if !defined(OPENSSL_NO_ASM) && defined(__GNUC__) && defined(__x86_64__)$/& \&\& (defined(__ELF__) || defined(__APPLE__))/' "$h"
    test "$(grep -c '(defined(__ELF__) || defined(__APPLE__))' "$h")" -ge 3
  fi
  # Its list of system libraries only comes with an actual build.
  touch rust/bridge/ffi/src/lib.rs
  cargo rustc --locked -p libsignal-ffi --release --target $target --crate-type staticlib -- --print native-static-libs > /tmp/rust.log 2>&1 || { tail -60 /tmp/rust.log; exit 1; }
  mkdir -p $lib
  cp target/$target/release/libsignal_ffi.a $lib/
  if [ "$os" = windows ]; then
    cp "$(find $CARGO_HOME/registry/src -path '*/windows_x86_64_gnu-*/lib/libwindows.0.5*.a' | head -1)" $lib/
    $w-ar rcs $lib/libdl.a   # signalmeow asks for -ldl, which Windows doesn't have
  fi
  grep -h native-static-libs: /tmp/rust.log | tail -1 | sed 's/.*native-static-libs: //' > $lib/done
  test -s $lib/done
  unset RUSTFLAGS
  cd /src
fi

if [ "$os" = windows ]; then
  export GOOS=windows GOARCH=amd64 CC=$w-gcc-posix CXX=$w-g++-posix CGO_LDFLAGS="-L$lib $(cat $lib/done) -static"
  go build -trimpath -ldflags="-s -w" -o out/peetmail-signal-x86_64-pc-windows-msvc.exe .
else
  export CGO_LDFLAGS="-L$lib"
  if [ "$2" = test ]; then
    test -z "$(gofmt -l .)" || { gofmt -d .; exit 1; }
    go vet .
    go test .
  fi
  go build -trimpath -ldflags="-s -w" -o out/peetmail-signal-x86_64-unknown-linux-gnu .
  # For `go test` outside the container.
  mkdir -p out/lib && cp -u $lib/libsignal_ffi.a out/lib/
fi
ls -l out
