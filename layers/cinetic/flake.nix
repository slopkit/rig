{
  description = "rig layer: cinetic — Remotion film kit, skills, ffmpeg, Python with numpy and OpenCV, and a headless Chrome shell";
  outputs = _: {
    layer = import ./default.nix;
  };
}
