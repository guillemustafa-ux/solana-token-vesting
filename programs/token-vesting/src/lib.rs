use anchor_lang::prelude::*;
use anchor_spl::token::{self, Mint, Token, TokenAccount, Transfer};

declare_id!("55JCny3FUdGfu7D4aMBThJHmucF1hLnyfp1hMaVk1KYB");

/// # Token Vesting — vesting lineal con cliff, revocable, sobre SPL tokens
///
/// Pieza #8 del portfolio (Track B Solana). El equivalente Solana del patrón
/// `VestingWallet` de OpenZeppelin, pero expresado en la arquitectura nativa de
/// Solana: en vez de un contrato con estado que custodia balances, hay una
/// **cuenta de vesting (PDA)** que describe el cronograma y una **bóveda (token
/// account propiedad de esa PDA)** que custodia los tokens. La PDA firma las
/// salidas de la bóveda vía CPI al SPL Token Program.
///
/// Cronograma (idéntico a la semántica de OZ + cliff):
///   - antes del `cliff_ts`: 0 liberable (aunque haya transcurrido tiempo).
///   - en/después del cliff: la porción lineal *desde `start_ts`* pasa a estar
///     disponible de golpe, y sigue liberándose linealmente hasta `end_ts`.
///   - en/después de `end_ts`: 100% liberado.
///
/// `release()` es permissionless (como en OZ): el destino es siempre el
/// beneficiario fijo, así que cualquiera puede gatillar la liberación —
/// keeper-friendly, sin superficie de ataque nueva. `revoke()` solo la puede
/// llamar el creador y solo si el vesting se creó `revocable`: congela lo ya
/// devengado a favor del beneficiario y le devuelve al creador lo no devengado.
#[program]
pub mod token_vesting {
    use super::*;

    /// Crea un vesting y fondea la bóveda con `total_amount` desde la ATA del creador.
    pub fn initialize(
        ctx: Context<Initialize>,
        total_amount: u64,
        start_ts: i64,
        cliff_ts: i64,
        end_ts: i64,
        revocable: bool,
    ) -> Result<()> {
        require!(total_amount > 0, VestingError::ZeroAmount);
        require!(end_ts > start_ts, VestingError::BadSchedule);
        require!(cliff_ts >= start_ts && cliff_ts <= end_ts, VestingError::BadCliff);

        let v = &mut ctx.accounts.vesting;
        v.creator = ctx.accounts.creator.key();
        v.beneficiary = ctx.accounts.beneficiary.key();
        v.mint = ctx.accounts.mint.key();
        v.total_amount = total_amount;
        v.released = 0;
        v.start_ts = start_ts;
        v.cliff_ts = cliff_ts;
        v.end_ts = end_ts;
        v.revocable = revocable;
        v.revoked = false;
        v.bump = ctx.bumps.vesting;
        v.vault_bump = ctx.bumps.vault;

        // Fondeo: ATA del creador -> bóveda (propiedad de la PDA de vesting).
        token::transfer(
            CpiContext::new(
                ctx.accounts.token_program.key(),
                Transfer {
                    from: ctx.accounts.creator_token_account.to_account_info(),
                    to: ctx.accounts.vault.to_account_info(),
                    authority: ctx.accounts.creator.to_account_info(),
                },
            ),
            total_amount,
        )?;

        emit!(VestingCreated {
            vesting: v.key(),
            creator: v.creator,
            beneficiary: v.beneficiary,
            mint: v.mint,
            total_amount,
            start_ts,
            cliff_ts,
            end_ts,
            revocable,
        });
        Ok(())
    }

    /// Libera al beneficiario todo lo devengado y todavía no liberado. Permissionless.
    pub fn release(ctx: Context<Release>) -> Result<()> {
        let now = Clock::get()?.unix_timestamp;
        let vesting = &ctx.accounts.vesting;

        let vested = vested_amount(vesting, now);
        let releasable = vested.saturating_sub(vesting.released);
        require!(releasable > 0, VestingError::NothingToRelease);

        // Snapshot para las seed de firma ANTES de mutar (evita doble borrow).
        let creator = vesting.creator;
        let beneficiary = vesting.beneficiary;
        let mint = vesting.mint;
        let bump = vesting.bump;

        // Effects antes de la interacción (CEI).
        ctx.accounts.vesting.released = ctx
            .accounts
            .vesting
            .released
            .checked_add(releasable)
            .ok_or(VestingError::MathOverflow)?;

        let signer_seeds: &[&[u8]] = &[
            b"vesting",
            creator.as_ref(),
            beneficiary.as_ref(),
            mint.as_ref(),
            std::slice::from_ref(&bump),
        ];

        token::transfer(
            CpiContext::new_with_signer(
                ctx.accounts.token_program.key(),
                Transfer {
                    from: ctx.accounts.vault.to_account_info(),
                    to: ctx.accounts.beneficiary_token_account.to_account_info(),
                    authority: ctx.accounts.vesting.to_account_info(),
                },
                &[signer_seeds],
            ),
            releasable,
        )?;

        emit!(TokensReleased { vesting: ctx.accounts.vesting.key(), amount: releasable });
        Ok(())
    }

    /// El creador revoca (solo si `revocable`): congela lo devengado a favor del
    /// beneficiario y le devuelve lo NO devengado. Idempotencia: no re-revocable.
    pub fn revoke(ctx: Context<Revoke>) -> Result<()> {
        let now = Clock::get()?.unix_timestamp;
        let vesting = &ctx.accounts.vesting;
        require!(vesting.revocable, VestingError::NotRevocable);
        require!(!vesting.revoked, VestingError::AlreadyRevoked);

        let vested = vested_amount(vesting, now);
        let unvested = vesting.total_amount.saturating_sub(vested);

        // Snapshot para las seed de firma.
        let creator = vesting.creator;
        let beneficiary = vesting.beneficiary;
        let mint = vesting.mint;
        let bump = vesting.bump;

        // Effects: congelamos el cronograma en "todo lo devengado ya está vencido".
        // Fijar los tres timestamps a `now` hace que vested_amount devuelva
        // exactamente `vested` para cualquier now' >= now (rama `now >= end_ts`),
        // así el beneficiario conserva y puede reclamar lo devengado, ni más ni menos.
        let v = &mut ctx.accounts.vesting;
        v.total_amount = vested;
        v.start_ts = now;
        v.cliff_ts = now;
        v.end_ts = now;
        v.revoked = true;

        if unvested > 0 {
            let signer_seeds: &[&[u8]] = &[
                b"vesting",
                creator.as_ref(),
                beneficiary.as_ref(),
                mint.as_ref(),
                std::slice::from_ref(&bump),
            ];
            token::transfer(
                CpiContext::new_with_signer(
                    ctx.accounts.token_program.key(),
                    Transfer {
                        from: ctx.accounts.vault.to_account_info(),
                        to: ctx.accounts.creator_token_account.to_account_info(),
                        authority: ctx.accounts.vesting.to_account_info(),
                    },
                    &[signer_seeds],
                ),
                unvested,
            )?;
        }

        emit!(VestingRevoked { vesting: ctx.accounts.vesting.key(), refunded: unvested, vested });
        Ok(())
    }
}

/// Cantidad devengada al instante `now`, en unidades del token.
/// `now >= cliff_ts >= start_ts` garantiza `now - start_ts >= 0` en la rama lineal;
/// la matemática va en u128 para no desbordar en el producto `total * elapsed`.
fn vested_amount(v: &Vesting, now: i64) -> u64 {
    if now < v.cliff_ts {
        0
    } else if now >= v.end_ts {
        v.total_amount
    } else {
        let elapsed = (now - v.start_ts) as u128;
        let duration = (v.end_ts - v.start_ts) as u128; // > 0 por invariante de initialize
        ((v.total_amount as u128 * elapsed) / duration) as u64
    }
}

#[account]
#[derive(InitSpace)]
pub struct Vesting {
    pub creator: Pubkey,
    pub beneficiary: Pubkey,
    pub mint: Pubkey,
    pub total_amount: u64,
    pub released: u64,
    pub start_ts: i64,
    pub cliff_ts: i64,
    pub end_ts: i64,
    pub revocable: bool,
    pub revoked: bool,
    pub bump: u8,
    pub vault_bump: u8,
}

#[derive(Accounts)]
pub struct Initialize<'info> {
    #[account(mut)]
    pub creator: Signer<'info>,

    /// CHECK: solo se usa su clave para derivar la PDA y fijar el beneficiario del vesting.
    pub beneficiary: UncheckedAccount<'info>,

    pub mint: Account<'info, Mint>,

    /// ATA del creador desde la que se fondea la bóveda.
    #[account(
        mut,
        constraint = creator_token_account.mint == mint.key() @ VestingError::MintMismatch,
        constraint = creator_token_account.owner == creator.key() @ VestingError::OwnerMismatch,
    )]
    pub creator_token_account: Account<'info, TokenAccount>,

    #[account(
        init,
        payer = creator,
        space = 8 + Vesting::INIT_SPACE,
        seeds = [b"vesting", creator.key().as_ref(), beneficiary.key().as_ref(), mint.key().as_ref()],
        bump,
    )]
    pub vesting: Account<'info, Vesting>,

    /// Bóveda: token account propiedad de la PDA de vesting (ella firma las salidas).
    #[account(
        init,
        payer = creator,
        seeds = [b"vault", vesting.key().as_ref()],
        bump,
        token::mint = mint,
        token::authority = vesting,
    )]
    pub vault: Account<'info, TokenAccount>,

    pub token_program: Program<'info, Token>,
    pub system_program: Program<'info, System>,
    pub rent: Sysvar<'info, Rent>,
}

#[derive(Accounts)]
pub struct Release<'info> {
    /// Permissionless: cualquiera paga la tx; el destino es el beneficiario fijo.
    pub signer: Signer<'info>,

    #[account(
        mut,
        seeds = [b"vesting", vesting.creator.as_ref(), vesting.beneficiary.as_ref(), vesting.mint.as_ref()],
        bump = vesting.bump,
    )]
    pub vesting: Account<'info, Vesting>,

    #[account(
        mut,
        seeds = [b"vault", vesting.key().as_ref()],
        bump = vesting.vault_bump,
    )]
    pub vault: Account<'info, TokenAccount>,

    /// ATA del beneficiario (destino). Debe ser del beneficiario y del mint correctos.
    #[account(
        mut,
        constraint = beneficiary_token_account.owner == vesting.beneficiary @ VestingError::OwnerMismatch,
        constraint = beneficiary_token_account.mint == vesting.mint @ VestingError::MintMismatch,
    )]
    pub beneficiary_token_account: Account<'info, TokenAccount>,

    pub token_program: Program<'info, Token>,
}

#[derive(Accounts)]
pub struct Revoke<'info> {
    #[account(mut)]
    pub creator: Signer<'info>,

    #[account(
        mut,
        has_one = creator @ VestingError::OnlyCreator,
        seeds = [b"vesting", vesting.creator.as_ref(), vesting.beneficiary.as_ref(), vesting.mint.as_ref()],
        bump = vesting.bump,
    )]
    pub vesting: Account<'info, Vesting>,

    #[account(
        mut,
        seeds = [b"vault", vesting.key().as_ref()],
        bump = vesting.vault_bump,
    )]
    pub vault: Account<'info, TokenAccount>,

    /// ATA del creador (recibe lo no devengado).
    #[account(
        mut,
        constraint = creator_token_account.owner == creator.key() @ VestingError::OwnerMismatch,
        constraint = creator_token_account.mint == vesting.mint @ VestingError::MintMismatch,
    )]
    pub creator_token_account: Account<'info, TokenAccount>,

    pub token_program: Program<'info, Token>,
}

#[event]
pub struct VestingCreated {
    pub vesting: Pubkey,
    pub creator: Pubkey,
    pub beneficiary: Pubkey,
    pub mint: Pubkey,
    pub total_amount: u64,
    pub start_ts: i64,
    pub cliff_ts: i64,
    pub end_ts: i64,
    pub revocable: bool,
}

#[event]
pub struct TokensReleased {
    pub vesting: Pubkey,
    pub amount: u64,
}

#[event]
pub struct VestingRevoked {
    pub vesting: Pubkey,
    pub refunded: u64,
    pub vested: u64,
}

#[error_code]
pub enum VestingError {
    #[msg("El monto total debe ser mayor que cero")]
    ZeroAmount,
    #[msg("end_ts debe ser posterior a start_ts")]
    BadSchedule,
    #[msg("cliff_ts debe estar entre start_ts y end_ts")]
    BadCliff,
    #[msg("No hay nada devengado para liberar todavia")]
    NothingToRelease,
    #[msg("Este vesting no es revocable")]
    NotRevocable,
    #[msg("Este vesting ya fue revocado")]
    AlreadyRevoked,
    #[msg("Solo el creador puede ejecutar esta accion")]
    OnlyCreator,
    #[msg("El mint del token account no coincide con el del vesting")]
    MintMismatch,
    #[msg("El owner del token account no es el esperado")]
    OwnerMismatch,
    #[msg("Overflow aritmetico")]
    MathOverflow,
}
