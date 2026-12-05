# ODIX Android sample

A small Android app that reads ODIX dictionaries through `libodix_ffi.so`, the JNI library built
from [`crates/odix-ffi`](../../crates/odix-ffi). It shows the whole read path in under 500 lines
of Kotlin, with no libraries beyond the Android framework:

- prefix search as you type (`matchKeyword`), and full-text search when the file has an index (`search`);
- exact lookup with the dictionary's key rules on Enter and for `entry://` links (`lookup`);
- the entries' HTML in a WebView (`entriesHtml`), with pictures, styles and fonts served from the
  dictionary's resource ZIP for `res://` links, and audio links played with `MediaPlayer`;
- the dictionary's META (`metaJson`) under About this dictionary.

It opens a bundled demo dictionary (16 fruit words written for this sample) on first run. Open…
picks your own `.odix` file; pick its `.res.zip` (or `.zip`) in the same go to get its resources.

## Build

You need the Android SDK, the Android NDK, a JDK 17 or newer, and Rust (rustup).

1. Build the native library for the sample's ABIs (arm64-v8a, armeabi-v7a and x86_64 for the
   emulator) into `app/src/main/jniLibs`:

   ```bash
   bash build-ffi.sh /path/to/android-ndk
   ```

   It works from Linux, macOS and Git Bash on Windows, and defaults to `$ANDROID_NDK_HOME`.
2. Open this folder in Android Studio and run the app, or from a shell:

   ```bash
   ./gradlew :app:installDebug
   ```

   Gradle finds the SDK through `ANDROID_HOME` or a `local.properties` file with `sdk.dir=...`.

Gradle doesn't build the Rust code, so run `build-ffi.sh` again after changing it. Without the
library the app starts and says so.

## Notes

- The JNI functions are named for the class `cn.jimex.dict.engine.odix.OdixNative` (the app the
  library was written for), so the sample keeps [that file](app/src/main/java/cn/jimex/dict/engine/odix/OdixNative.kt)
  in that package. Copy it as is into your own app; its comments describe every call.
- The reader opens files by path and maps them into memory, so the sample copies picked files into
  its own storage. An app with access to the files can open them where they are.
- `OdixNative` also has the converter (`convert`, MDX to ODIX) and patching (`merge`) used by the
  full app; the sample leaves them out of its UI.
- The demo dictionary is built from [`demo/demo.txt`](demo/demo.txt) and [`demo/res`](demo/res)
  with `bash demo/build-demo.sh`, which runs `odix-cli build` from this workspace.
