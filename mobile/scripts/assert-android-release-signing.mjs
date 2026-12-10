import { existsSync, readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const mobileRoot = fileURLToPath(new URL("..", import.meta.url));
const gradlePath = path.join(mobileRoot, "android", "app", "build.gradle");
const appDirectory = path.dirname(gradlePath);

function check(condition, message) {
  if (!condition) {
    throw new Error(`Android release signing assertion failed: ${message}`);
  }
}

function extractBlock(source, declaration) {
  const start = source.indexOf(declaration);
  check(start >= 0, `missing ${declaration.trim()}`);
  const openingBrace = source.indexOf("{", start);
  let depth = 0;
  for (let index = openingBrace; index < source.length; index += 1) {
    if (source[index] === "{") depth += 1;
    if (source[index] === "}") {
      depth -= 1;
      if (depth === 0) return source.slice(start, index + 1);
    }
  }
  throw new Error(`Android release signing assertion failed: unclosed ${declaration.trim()}`);
}

check(existsSync(gradlePath), "android/app/build.gradle is missing; run expo prebuild first");
const gradle = readFileSync(gradlePath, "utf8");

check(
  gradle.includes('def futureosReleaseKeystorePropertiesFile = file("keystore.properties")'),
  "the generated Gradle file does not address app/keystore.properties",
);
check(
  gradle.includes(
    "futureosReleaseKeystoreProperties.load(new FileInputStream(futureosReleaseKeystorePropertiesFile))",
  ),
  "the generated Gradle file does not load keystore.properties",
);

const signingConfigs = extractBlock(gradle, "    signingConfigs {");
const releaseSigning = extractBlock(signingConfigs, "        release {");
for (const assignment of [
  'storeFile file(futureosReleaseKeystoreProperties["storeFile"])',
  'storePassword futureosReleaseKeystoreProperties["storePassword"]',
  'keyAlias futureosReleaseKeystoreProperties["keyAlias"]',
  'keyPassword futureosReleaseKeystoreProperties["keyPassword"]',
]) {
  check(releaseSigning.includes(assignment), `release signingConfig is missing ${assignment}`);
}

const buildTypes = extractBlock(gradle, "    buildTypes {");
const releaseBuild = extractBlock(buildTypes, "        release {");
check(
  releaseBuild.includes("signingConfig signingConfigs.release"),
  "release build type must explicitly use signingConfigs.release",
);
check(
  !releaseBuild.includes("signingConfig signingConfigs.debug"),
  "release build type must not use signingConfigs.debug",
);

const propertiesPath = path.join(appDirectory, "keystore.properties");
check(
  existsSync(propertiesPath),
  "app/keystore.properties is missing; restore it after expo prebuild",
);
const properties = new Map(
  readFileSync(propertiesPath, "utf8")
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter((line) => line && !line.startsWith("#") && line.includes("="))
    .map((line) => {
      const separator = line.indexOf("=");
      return [line.slice(0, separator).trim(), line.slice(separator + 1).trim()];
    }),
);
for (const name of ["storeFile", "storePassword", "keyAlias", "keyPassword"]) {
  check(properties.get(name), `keystore.properties has no non-empty ${name}`);
}
const keystorePath = path.resolve(appDirectory, properties.get("storeFile"));
check(existsSync(keystorePath), "the keystore referenced by storeFile is missing");

process.stdout.write(
  "Android release signing: PASS (release build type, release signingConfig, properties, and keystore verified)\n",
);
