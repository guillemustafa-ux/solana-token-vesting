import * as anchor from "@coral-xyz/anchor";
import { Program } from "@coral-xyz/anchor";
import { TokenVesting } from "../target/types/token_vesting";
import {
  createMint,
  getOrCreateAssociatedTokenAccount,
  mintTo,
  getAccount,
} from "@solana/spl-token";
import { PublicKey, Keypair } from "@solana/web3.js";
import { assert } from "chai";

/**
 * Suite del programa de vesting. Los timestamps se eligen RELATIVOS a `now`
 * (un vesting ya 100% vencido, uno todavía en cliff, etc.) para no depender de
 * "warpear" el reloj — algo que solana-test-validator no expone tan
 * cómodamente como el `vm.warp` de Foundry. Así los casos son deterministas
 * sin tocar el Clock.
 *
 * Nota honesta de entorno: en esta máquina Windows nativa, solana-test-validator
 * falla al desempaquetar el génesis ("Acceso denegado") — el mismo gap
 * documentado en la pieza #7. Estos tests están escritos para correr contra un
 * validator local (o un devnet efímero); la evidencia on-chain real de que el
 * programa funciona vive en `scripts/live-demo.ts`, ejecutado contra devnet.
 */
describe("token-vesting", () => {
  const provider = anchor.AnchorProvider.env();
  anchor.setProvider(provider);
  const program = anchor.workspace.TokenVesting as Program<TokenVesting>;
  const connection = provider.connection;
  const creator = (provider.wallet as anchor.Wallet).payer;

  let mint: PublicKey;
  let creatorAta: PublicKey;

  const TOKENS = 1_000_000n; // 1 token con 6 decimales

  before(async () => {
    mint = await createMint(connection, creator, creator.publicKey, null, 6);
    const ata = await getOrCreateAssociatedTokenAccount(connection, creator, mint, creator.publicKey);
    creatorAta = ata.address;
    await mintTo(connection, creator, mint, creatorAta, creator, Number(TOKENS) * 10);
  });

  function pdas(beneficiary: PublicKey) {
    const [vesting] = PublicKey.findProgramAddressSync(
      [Buffer.from("vesting"), creator.publicKey.toBuffer(), beneficiary.toBuffer(), mint.toBuffer()],
      program.programId
    );
    const [vault] = PublicKey.findProgramAddressSync(
      [Buffer.from("vault"), vesting.toBuffer()],
      program.programId
    );
    return { vesting, vault };
  }

  it("libera todo cuando el vesting ya venció por completo", async () => {
    const beneficiary = Keypair.generate().publicKey;
    const { vesting, vault } = pdas(beneficiary);
    const now = Math.floor(Date.now() / 1000);

    // start y end en el pasado => 100% vencido ya mismo.
    await program.methods
      .initialize(new anchor.BN(Number(TOKENS)), new anchor.BN(now - 100), new anchor.BN(now - 100), new anchor.BN(now - 50), false)
      .accounts({ creator: creator.publicKey, beneficiary, mint, creatorTokenAccount: creatorAta, vesting, vault })
      .rpc();

    const benAta = await getOrCreateAssociatedTokenAccount(connection, creator, mint, beneficiary);
    await program.methods
      .release()
      .accounts({ signer: creator.publicKey, vesting, vault, beneficiaryTokenAccount: benAta.address })
      .rpc();

    const bal = await getAccount(connection, benAta.address);
    assert.equal(bal.amount.toString(), TOKENS.toString(), "el beneficiario recibió el total");
  });

  it("revierte al liberar antes del cliff", async () => {
    const beneficiary = Keypair.generate().publicKey;
    const { vesting, vault } = pdas(beneficiary);
    const now = Math.floor(Date.now() / 1000);

    // cliff dentro de 1 hora => nada liberable ahora.
    await program.methods
      .initialize(new anchor.BN(Number(TOKENS)), new anchor.BN(now), new anchor.BN(now + 3600), new anchor.BN(now + 7200), false)
      .accounts({ creator: creator.publicKey, beneficiary, mint, creatorTokenAccount: creatorAta, vesting, vault })
      .rpc();

    const benAta = await getOrCreateAssociatedTokenAccount(connection, creator, mint, beneficiary);
    try {
      await program.methods
        .release()
        .accounts({ signer: creator.publicKey, vesting, vault, beneficiaryTokenAccount: benAta.address })
        .rpc();
      assert.fail("debería haber revertido: nada devengado");
    } catch (e: any) {
      assert.include(e.toString(), "NothingToRelease");
    }
  });

  it("revoke devuelve lo no devengado al creador y no lo puede llamar un tercero", async () => {
    const beneficiary = Keypair.generate().publicKey;
    const { vesting, vault } = pdas(beneficiary);
    const now = Math.floor(Date.now() / 1000);

    // Revocable, con cliff futuro => en el momento del revoke, vested = 0.
    await program.methods
      .initialize(new anchor.BN(Number(TOKENS)), new anchor.BN(now), new anchor.BN(now + 3600), new anchor.BN(now + 7200), true)
      .accounts({ creator: creator.publicKey, beneficiary, mint, creatorTokenAccount: creatorAta, vesting, vault })
      .rpc();

    // Un tercero no puede revocar (has_one = creator).
    const intruder = Keypair.generate();
    const intruderAta = await getOrCreateAssociatedTokenAccount(connection, creator, mint, intruder.publicKey);
    try {
      await program.methods
        .revoke()
        .accounts({ creator: intruder.publicKey, vesting, vault, creatorTokenAccount: intruderAta.address })
        .signers([intruder])
        .rpc();
      assert.fail("un tercero no debería poder revocar");
    } catch (e: any) {
      // constraint has_one / seeds fallan
      assert.ok(e);
    }

    const before = await getAccount(connection, creatorAta);
    await program.methods
      .revoke()
      .accounts({ creator: creator.publicKey, vesting, vault, creatorTokenAccount: creatorAta })
      .rpc();
    const after = await getAccount(connection, creatorAta);

    assert.equal((after.amount - before.amount).toString(), TOKENS.toString(), "el creador recuperó todo lo no devengado");

    const v = await program.account.vesting.fetch(vesting);
    assert.isTrue(v.revoked, "quedó marcado como revocado");
  });
});
