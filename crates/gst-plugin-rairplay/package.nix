{ inputs, lib, ... }: {
  perSystem =
    {
      config,
      pkgs,
      craneLib,
      ...
    }:
    let
      gstPlugins = with pkgs.gst_all_1; [
        gstreamer
        gst-plugins-base
        gst-plugins-bad
        gst-plugins-good
      ];
      darwin = pkgs.stdenv.hostPlatform.isDarwin;
      videoSink = if darwin then "glimagesink async=false qos=false" else "autovideosink";
      audioSink = if darwin then "osxaudiosink async=false buffer-time=40000" else "autoaudiosink";
    in
    {
      packages.gst-rairplay =
        let
          localManifest = lib.importTOML ./Cargo.toml;
        in
        craneLib.buildPackage rec {
          pname = localManifest.package.name;

          src = craneLib.cleanCargoSource inputs.self;

          cargoExtraArgs = "-p ${pname}";

          FAIRPLAY3_SRC = "${pkgs.shairplay.src}/src/lib/playfair";

          nativeBuildInputs = [ pkgs.pkg-config ];
          propagatedBuildInputs = gstPlugins;

          postInstall = ''
            library="$out/lib/lib${localManifest.lib.name}"
            mkdir -p "$out/lib/gstreamer-1.0"
            mv "$library${pkgs.stdenv.hostPlatform.extensions.sharedLibrary}" "$out/lib/gstreamer-1.0/"
            rm -f "$library.rmeta"
          '';

          meta = {
            inherit (localManifest.package) description;
            license = lib.licenses.gpl3Only;
          };
        };

      apps.gst-live = {
        type = "app";
        meta.description = "Play AirPlay video and audio with GStreamer";
        program = lib.getExe (
          pkgs.writeShellApplication {
            name = "rairplay";
            runtimeInputs = [ pkgs.gst_all_1.gstreamer ];
            runtimeEnv.GST_PLUGIN_PATH_1_0 = lib.makeSearchPathOutput "lib" "lib/gstreamer-1.0" (
              [ config.packages.gst-rairplay ] ++ gstPlugins ++ lib.optional darwin pkgs.gst_all_1.gst-libav
            );
            text = ''
              # ":" relinks replacement pads. A queue on audio can still be draining EOS when the new pad starts.
              exec gst-launch-1.0 rairplaysrc name=air "$@" \
                air.video_0 : queue ! decodebin force-sw-decoders=${lib.boolToString darwin} ! videoconvert ! ${videoSink} \
                air.audio_0 : decodebin ! audioconvert ! audioresample ! ${audioSink}
            '';
          }
        );
      };
    };
}
