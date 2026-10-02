{ lib, pkgs, ... }:
{
    description = "Android platform tools: adb and fastboot.";

    packages = [
      pkgs.android-tools
    ];

    sandbox = {
      network.allow = [
        { domain = "dl.google.com"; }
        { domain = "dl-ssl.google.com"; }
        { domain = "maven.google.com"; }
        { domain = "developer.android.com"; }
      ];
      fs.writeAllow = [ "/workspace" "/home/agent" ];
    };
}
