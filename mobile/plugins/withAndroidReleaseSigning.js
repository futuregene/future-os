const { withAppBuildGradle } = require("@expo/config-plugins");

const MARKER = "futureosReleaseKeystoreProperties";
const PROPERTIES_LOADER = `
// Injected by mobile/plugins/withAndroidReleaseSigning.js.
// CI restores this file only after prebuild, because prebuild recreates android/.
def futureosReleaseKeystoreProperties = new Properties()
def futureosReleaseKeystorePropertiesFile = file("keystore.properties")
if (futureosReleaseKeystorePropertiesFile.exists()) {
    futureosReleaseKeystoreProperties.load(new FileInputStream(futureosReleaseKeystorePropertiesFile))
}
`;
const RELEASE_SIGNING_CONFIG = `        release {
            if (futureosReleaseKeystorePropertiesFile.exists()) {
                storeFile file(futureosReleaseKeystoreProperties["storeFile"])
                storePassword futureosReleaseKeystoreProperties["storePassword"]
                keyAlias futureosReleaseKeystoreProperties["keyAlias"]
                keyPassword futureosReleaseKeystoreProperties["keyPassword"]
            }
        }
`;
const SIGNING_CONFIGS_ANCHOR = "    signingConfigs {\n";
const RELEASE_DEBUG_SIGNING = `            signingConfig signingConfigs.debug
            def enableShrinkResources`;

// android/ is generated, so the release signing wiring belongs in a config
// plugin. Without keystore.properties the release signingConfig stays empty;
// importantly, the release build type never falls back to the debug identity.
module.exports = function withAndroidReleaseSigning(config) {
  return withAppBuildGradle(config, (cfg) => {
    if (cfg.modResults.language !== "groovy") {
      throw new Error("withAndroidReleaseSigning expects a Groovy app/build.gradle");
    }

    let contents = cfg.modResults.contents;
    if (contents.includes(MARKER)) return cfg;
    if (!contents.includes(SIGNING_CONFIGS_ANCHOR)) {
      throw new Error(
        "withAndroidReleaseSigning: signingConfigs block not found; re-anchor the injection",
      );
    }
    if (!contents.includes(RELEASE_DEBUG_SIGNING)) {
      throw new Error(
        "withAndroidReleaseSigning: release build type no longer uses the expected debug-signing anchor",
      );
    }

    contents = contents.replace(
      "\nandroid {\n",
      `${PROPERTIES_LOADER}\nandroid {\n`,
    );
    contents = contents.replace(
      SIGNING_CONFIGS_ANCHOR,
      SIGNING_CONFIGS_ANCHOR + RELEASE_SIGNING_CONFIG,
    );
    contents = contents.replace(
      RELEASE_DEBUG_SIGNING,
      `            signingConfig signingConfigs.release
            def enableShrinkResources`,
    );
    cfg.modResults.contents = contents;
    return cfg;
  });
};
