# Toolchain paths for building Goya (installed into the user's home, no sudo)
export PATH="$HOME/.cargo/bin:$HOME/.local/node/bin:$HOME/.local/cmake/CMake.app/Contents/bin:$PATH"
# Stable local code-signing identity (self-signed, in the login keychain). A certificate-based
# signature keeps macOS Accessibility/Microphone grants across rebuilds; ad-hoc ("-") signatures
# change every build and force re-granting. CI doesn't have it and keeps using ad-hoc.
if security find-identity -p codesigning 2>/dev/null | grep -q "Goya Local Code Sign"; then
  export APPLE_SIGNING_IDENTITY="Goya Local Code Sign"
fi
