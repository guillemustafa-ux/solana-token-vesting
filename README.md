# Token Vesting (Solana / Anchor)

Vesting **lineal con cliff, revocable**, sobre SPL tokens. El equivalente Solana
del `VestingWallet` de OpenZeppelin — pero expresado en la arquitectura nativa de
Solana, no traducido línea por línea. Pieza #8 del portfolio (Track B Solana);
complementa la pieza #7 ([`solana-access-pass`](https://github.com/guillemustafa-ux/solana-access-pass)):
aquella era una suscripción por tiempo, esta es liberación progresiva de fondos.

## Qué hace

Un **creador** bloquea `total_amount` de un SPL token a favor de un **beneficiario**,
según un cronograma. El beneficiario (o cualquiera, ver abajo) reclama lo devengado
a medida que pasa el tiempo. Si el vesting se creó `revocable`, el creador puede
cortarlo: el beneficiario conserva lo ya devengado y el creador recupera el resto.

Cronograma (semántica idéntica a OZ + cliff):

- **antes del `cliff_ts`**: 0 liberable, aunque haya pasado tiempo.
- **en/después del cliff**: la porción lineal *desde `start_ts`* queda disponible de
  golpe, y sigue liberándose linealmente hasta `end_ts`.
- **en/después de `end_ts`**: 100% liberado.

```
vested(now) = 0                                    si now < cliff_ts
            = total                                si now >= end_ts
            = total * (now - start) / (end - start) en el medio
```

## El mapeo EVM ↔ Solana (por qué difiere, no solo cómo)

| Concepto | Ethereum (`VestingWallet`) | Esta implementación (Solana/Anchor) |
|---|---|---|
| Dónde vive el estado | Variables de storage en el contrato | Cuenta **`Vesting` (PDA)** derivada de `(creator, beneficiary, mint)` |
| Quién custodia los tokens | El propio contrato (su balance ERC-20) | Una **bóveda**: token account cuya `authority` es la PDA de vesting |
| Quién puede mover la bóveda | El contrato (`msg.sender == address(this))` | La PDA **firma por CPI** con sus seeds (`invoke_signed`) |
| Identidad del beneficiario | Dirección guardada en storage | Clave incrustada en las **seeds del PDA** — la ubicación *es* la identidad |
| "1 vesting por X" | Un contrato desplegado por beneficiario | Un PDA único por `(creator, beneficiary, mint)`, sin desplegar nada |
| Transferencia de tokens | `token.transfer(...)` directo | **CPI** al SPL Token Program (`token::transfer` con signer seeds) |
| Revoke | Setter que marca revocado + retira | Instrucción `revoke` gated por `has_one = creator` |

## Instrucciones

- **`initialize(total_amount, start_ts, cliff_ts, end_ts, revocable)`** — crea el PDA
  de vesting + la bóveda, y la fondea con `total_amount` desde la ATA del creador
  (CPI transfer). Valida `total>0`, `end>start`, `start<=cliff<=end`.
- **`release()`** — transfiere al beneficiario todo lo devengado y aún no liberado.
  **Permissionless** (igual que OZ): el destino es el beneficiario fijo, así que
  cualquiera puede gatillarlo (keeper-friendly) sin abrir superficie de ataque.
- **`revoke()`** — solo el creador, solo si `revocable` y no revocado antes. Congela
  el cronograma en "lo devengado ya está vencido" (fija los tres timestamps a `now` y
  `total_amount = vested`) y devuelve lo no devengado a la ATA del creador.

## Seguridad

- **Checks-Effects-Interactions**: `released` se actualiza *antes* del CPI de salida;
  el `checked_add` corta cualquier overflow.
- **Matemática en u128** para el producto `total * elapsed` (no desborda; el resultado
  vuelve a `u64`). `now >= cliff >= start` garantiza que la resta de la rama lineal es
  no negativa.
- **Autoridad de la bóveda = la PDA de vesting**: nadie fuera del programa puede mover
  esos tokens; la PDA solo firma dentro de `release`/`revoke`.
- **Constraints de Anchor**: `has_one = creator` en `revoke`; los token accounts se
  validan por `mint` y `owner` esperados; las seeds + `bump` fijan cada PDA.
- **Revoke idempotente**: `AlreadyRevoked` impide re-ejecutarlo; `NotRevocable` corta
  los vestings no revocables.

## Build / test / deploy

```bash
# Compilar el programa (SBF)
cargo-build-sbf

# Generar el IDL + tipos TS
anchor idl build

# Deploy a devnet
solana program deploy target/deploy/token_vesting.so --url devnet

# Demo en vivo contra devnet (evidencia on-chain real)
ANCHOR_PROVIDER_URL=https://api.devnet.solana.com \
ANCHOR_WALLET=~/.config/solana/id.json \
npx ts-node scripts/live-demo.ts
```

### Nota honesta de entorno (Windows nativo)

En esta máquina Windows nativa, `solana-test-validator` falla al desempaquetar el
génesis (`Acceso denegado`) — el mismo gap de soporte documentado en la pieza #7. Por
eso los tests de [`tests/token-vesting.ts`](tests/token-vesting.ts) están **escritos
pero no corridos localmente**; la evidencia de que el programa funciona es el
**deploy real + la demo en vivo en devnet** (abajo). No se finge un `anchor test` en
verde que este entorno no puede producir.

## Evidencia en devnet

Programa desplegado y **ciclo `initialize → release` ejecutado de verdad** contra
devnet con un SPL token real (vesting ya vencido → el beneficiario recibió el 100%).
Todo verificable en el explorer:

| Qué | Valor | Explorer |
|---|---|---|
| Program ID | `55JCny3FUdGfu7D4aMBThJHmucF1hLnyfp1hMaVk1KYB` | [ver](https://explorer.solana.com/address/55JCny3FUdGfu7D4aMBThJHmucF1hLnyfp1hMaVk1KYB?cluster=devnet) |
| Deploy (tx) | `3amEEtbsLnaywXwznEw9vg79xZbK459Hxse5UmSLqPd4Zu1Si2JHSv1tidFPhvXjMf8QdZ5d4nBYEz4rw1mQL1AV` | [ver](https://explorer.solana.com/tx/3amEEtbsLnaywXwznEw9vg79xZbK459Hxse5UmSLqPd4Zu1Si2JHSv1tidFPhvXjMf8QdZ5d4nBYEz4rw1mQL1AV?cluster=devnet) |
| SPL mint de la demo | `BpaPNm8Gd7coAdM4McNSNP2M1D9hyRgkV5fptypZYHQ9` | [ver](https://explorer.solana.com/address/BpaPNm8Gd7coAdM4McNSNP2M1D9hyRgkV5fptypZYHQ9?cluster=devnet) |
| `initialize` (tx) | `jjeX12iHewBkWWu5v4qyixY4DZy4aMtzdpD3wUzBd8RRLb2SE91L7U5ZaFw9cx1rwZXLMNihKaqBuB8a7on5eRs` | [ver](https://explorer.solana.com/tx/jjeX12iHewBkWWu5v4qyixY4DZy4aMtzdpD3wUzBd8RRLb2SE91L7U5ZaFw9cx1rwZXLMNihKaqBuB8a7on5eRs?cluster=devnet) |
| `release` (tx) | `4K3U6FDpvoXR35YbJBi6AMxDhpZbyAbvWHpXnnVGDRR95KW7fba9dsYuf8vM1aHCmL7XRZzZGimf47HxZUdTNQ3j` | [ver](https://explorer.solana.com/tx/4K3U6FDpvoXR35YbJBi6AMxDhpZbyAbvWHpXnnVGDRR95KW7fba9dsYuf8vM1aHCmL7XRZzZGimf47HxZUdTNQ3j?cluster=devnet) |

Reproducible con [`scripts/live-demo.ts`](scripts/live-demo.ts).
