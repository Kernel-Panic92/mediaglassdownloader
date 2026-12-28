#!/usr/bin/env node
// Verifica que la firma del actualizador en dist/latest.json y el archivo .sig
// correspondan al instalador publicado y a la pubkey configurada en tauri.conf.json.
// Sin dependencias externas: usa Ed25519 y BLAKE2b-512 de node:crypto.

import { createHash, createPublicKey, verify } from "node:crypto";
import { existsSync, readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const args = process.argv.slice(2);

function argValue(flag, fallback) {
  const index = args.indexOf(flag);
  return index >= 0 && args[index + 1] ? args[index + 1] : fallback;
}

const distDir = path.resolve(repoRoot, argValue("--dist", "dist"));
const configPath = path.resolve(repoRoot, argValue("--config", "src-tauri/tauri.conf.json"));
const manifestName = argValue("--manifest", "latest.json");

function fail(message) {
  console.error("[verify-updater] ERROR: " + message);
  process.exit(1);
}

function decodeBase64(value, label) {
  const trimmed = String(value || "").trim();
  if (!trimmed) {
    fail(label + " está vacío");
  }
  if (!/^[A-Za-z0-9+/]+={0,2}$/.test(trimmed.replace(/\s+/g, ""))) {
    fail(label + " no es base64 válido");
  }
  return Buffer.from(trimmed.replace(/\s+/g, ""), "base64");
}

const config = JSON.parse(readFileSync(configPath, "utf8"));
const pubkeyBase64 = config?.plugins?.updater?.pubkey;
if (typeof pubkeyBase64 !== "string") {
  fail("falta plugins.updater.pubkey en " + configPath);
}

const pubkeyText = decodeBase64(pubkeyBase64, "plugins.updater.pubkey").toString("utf8");
const pubkeyLines = pubkeyText.trim().split(/\r?\n/);
if (pubkeyLines.length < 2) {
  fail("plugins.updater.pubkey no tiene el formato minisign esperado (comentario + clave)");
}
const pubkeyBin = Buffer.from(pubkeyLines[1].trim(), "base64");
if (pubkeyBin.length !== 42) {
  fail("plugins.updater.pubkey debe decodificar 42 bytes (alg + keyid + clave Ed25519), recibidos " + pubkeyBin.length);
}
const pubAlg = pubkeyBin.subarray(0, 2).toString("latin1");
if (pubAlg !== "Ed" && pubAlg !== "ED") {
  fail("plugins.updater.pubkey usa un algoritmo no soportado: " + JSON.stringify(pubAlg));
}
const pubKeyId = pubkeyBin.subarray(2, 10);
const rawPublicKey = pubkeyBin.subarray(10, 42);

const manifestPath = path.join(distDir, manifestName);
if (!existsSync(manifestPath)) {
  fail("no existe " + manifestPath);
}
const manifest = JSON.parse(readFileSync(manifestPath, "utf8"));
const platform = manifest?.platforms?.["windows-x86_64"];
if (!platform || typeof platform.signature !== "string" || typeof platform.url !== "string") {
  fail(manifestName + " no contiene platforms['windows-x86_64'].signature y .url");
}
if (String(manifest.version) !== String(config.version)) {
  fail(manifestName + ".version=" + manifest.version + " no coincide con tauri.conf.json version=" + config.version);
}

let installerName;
try {
  installerName = decodeURIComponent(new URL(platform.url).pathname.split("/").pop() || "");
} catch (_error) {
  fail("la URL del instalador en " + manifestName + " no es válida: " + platform.url);
}
if (!installerName) {
  fail("no se pudo obtener el nombre del instalador desde la URL de " + manifestName);
}
const installerPath = path.join(distDir, installerName);
if (!existsSync(installerPath)) {
  fail("no existe el instalador " + installerPath);
}

const sigPath = installerPath + ".sig";
if (!existsSync(sigPath)) {
  fail("no existe el archivo de firma " + sigPath);
}
const sigFileContent = readFileSync(sigPath, "utf8").trim();
if (sigFileContent !== platform.signature.trim()) {
  fail("la firma de " + manifestName + " no coincide con " + sigPath);
}

const signatureText = decodeBase64(platform.signature, "signature de " + manifestName).toString("utf8");
const signatureLines = signatureText.trim().split(/\r?\n/);
if (signatureLines.length !== 4) {
  fail("la firma minisign debe tener 4 líneas, tiene " + signatureLines.length);
}
if (!signatureLines[0].startsWith("untrusted comment: ")) {
  fail("la primera línea de la firma no es un untrusted comment");
}
if (!signatureLines[2].startsWith("trusted comment: ")) {
  fail("la tercera línea de la firma no es un trusted comment");
}
const signatureBin = Buffer.from(signatureLines[1].trim(), "base64");
if (signatureBin.length !== 74) {
  fail("la firma Ed25519 debe decodificar 74 bytes (alg + keyid + firma), recibidos " + signatureBin.length);
}
const sigAlg = signatureBin.subarray(0, 2).toString("latin1");
if (sigAlg !== "Ed" && sigAlg !== "ED") {
  fail("la firma usa un algoritmo no soportado: " + JSON.stringify(sigAlg));
}
const sigKeyId = signatureBin.subarray(2, 10);
if (!sigKeyId.equals(pubKeyId)) {
  fail(
    "la firma fue creada con otra clave (keyid " +
      sigKeyId.toString("hex") +
      ") que plugins.updater.pubkey (keyid " +
      pubKeyId.toString("hex") +
      ")"
  );
}
const signature = signatureBin.subarray(10, 74);
const globalSignature = Buffer.from(signatureLines[3].trim(), "base64");
if (globalSignature.length !== 64) {
  fail("la firma global del trusted comment debe tener 64 bytes, recibidos " + globalSignature.length);
}
const trustedComment = signatureLines[2].slice("trusted comment: ".length);

const versionField = trustedComment
  .split("\t")
  .find((field) => field.startsWith("version:"));
if (!versionField) {
  fail("el trusted comment de la firma no contiene version:<versión>");
}
const signedVersion = versionField.slice("version:".length).trim();
if (signedVersion.replace(/^v/i, "") !== String(manifest.version).replace(/^v/i, "")) {
  fail(
    "la versión firmada (" +
      signedVersion +
      ") no coincide con " +
      manifestName +
      ".version (" +
      manifest.version +
      ")"
  );
}

const publicKey = createPublicKey({
  key: Buffer.concat([
    Buffer.from("302a300506032b6570032100", "hex"),
    rawPublicKey,
  ]),
  format: "der",
  type: "spki",
});

const installerBytes = readFileSync(installerPath);
const signedPayload = sigAlg === "ED"
  ? createHash("blake2b512").update(installerBytes).digest()
  : installerBytes;
if (!verify(null, signedPayload, publicKey, signature)) {
  fail(
    "la firma Ed25519 del instalador NO verifica con plugins.updater.pubkey. " +
      "Revisa que la pubkey en tauri.conf.json sea exactamente la clave pública real de TAURI_SIGNING_PRIVATE_KEY."
  );
}
const globalMessage = Buffer.concat([signature, Buffer.from(trustedComment, "utf8")]);
if (!verify(null, globalMessage, publicKey, globalSignature)) {
  fail("la firma global del trusted comment NO verifica con plugins.updater.pubkey");
}

console.log(
  "[verify-updater] OK: " +
    installerName +
    " v" +
    manifest.version +
    " firmado con keyid " +
    pubKeyId.toString("hex") +
    " y verificado contra plugins.updater.pubkey."
);
