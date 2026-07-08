/**
 * Demo en vivo contra devnet — la evidencia on-chain real de que el programa
 * funciona, en lugar de (o además de) los tests locales que el
 * solana-test-validator de esta máquina Windows no puede correr.
 *
 * Hace el ciclo completo con un SPL token real:
 *   1. crea un mint nuevo (6 decimales) y mintea al creador,
 *   2. `initialize` un vesting YA 100% vencido (start/end en el pasado),
 *   3. `release` al beneficiario y verifica que recibió el total.
 *
 * Uso:
 *   export ANCHOR_PROVIDER_URL=https://api.devnet.solana.com
 *   export ANCHOR_WALLET=~/.config/solana/id.json
 *   npx ts-node scripts/live-demo.ts
 *
 * Imprime cada signature para citarla en el README / explorer.
 */
import * as anchor from "@coral-xyz/anchor";
import {
  createMint,
  getOrCreateAssociatedTokenAccount,
  mintTo,
  getAccount,
} from "@solana/spl-token";
import { PublicKey, Keypair } from "@solana/web3.js";
// IDL cargado en runtime (el program id vive en idl.address) — así el script no
// depende de los types TS que `anchor build` generaría; ver README (gotcha Windows).
import idl from "../target/idl/token_vesting.json";

async function main() {
  const provider = anchor.AnchorProvider.env();
  anchor.setProvider(provider);
  const program = new anchor.Program(idl as anchor.Idl, provider);
  const connection = provider.connection;
  const creator = (provider.wallet as anchor.Wallet).payer;

  console.log("Programa:", program.programId.toBase58());
  console.log("Creador :", creator.publicKey.toBase58());

  const mint = await createMint(connection, creator, creator.publicKey, null, 6);
  console.log("Mint    :", mint.toBase58());

  const creatorAta = await getOrCreateAssociatedTokenAccount(connection, creator, mint, creator.publicKey);
  const TOKENS = 1_000_000; // 1 token (6 dec)
  await mintTo(connection, creator, mint, creatorAta.address, creator, TOKENS);

  const beneficiary = Keypair.generate().publicKey;
  const [vesting] = PublicKey.findProgramAddressSync(
    [Buffer.from("vesting"), creator.publicKey.toBuffer(), beneficiary.toBuffer(), mint.toBuffer()],
    program.programId
  );
  const [vault] = PublicKey.findProgramAddressSync(
    [Buffer.from("vault"), vesting.toBuffer()],
    program.programId
  );

  const now = Math.floor(Date.now() / 1000);
  const initSig = await program.methods
    .initialize(new anchor.BN(TOKENS), new anchor.BN(now - 100), new anchor.BN(now - 100), new anchor.BN(now - 50), false)
    .accounts({ creator: creator.publicKey, beneficiary, mint, creatorTokenAccount: creatorAta.address, vesting, vault })
    .rpc();
  console.log("initialize sig:", initSig);

  const benAta = await getOrCreateAssociatedTokenAccount(connection, creator, mint, beneficiary);
  const relSig = await program.methods
    .release()
    .accounts({ signer: creator.publicKey, vesting, vault, beneficiaryTokenAccount: benAta.address })
    .rpc();
  console.log("release sig  :", relSig);

  const bal = await getAccount(connection, benAta.address);
  console.log(`beneficiario recibió: ${bal.amount} (esperado ${TOKENS})`);
  if (bal.amount.toString() !== TOKENS.toString()) throw new Error("mismatch");
  console.log("OK — ciclo initialize -> release confirmado on-chain en devnet.");
}

main().then(
  () => process.exit(0),
  (e) => {
    console.error(e);
    process.exit(1);
  }
);
