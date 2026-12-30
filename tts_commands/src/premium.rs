use std::{borrow::Cow, fmt::Write as _};

use aformat::aformat;

use poise::{
    CreateReply,
    futures_util::{StreamExt as _, stream::BoxStream},
    serenity_prelude::{self as serenity, builder::*},
};

use ::serenity::model::channel::MessageFlags;
use tts_core::{
    common::remove_premium,
    constants::PREMIUM_NEUTRAL_COLOUR,
    structs::{Command, CommandResult, Context, Result, TTSMode},
    traits::PoiseContextExt,
};

use crate::TTS_PREMIUM_ICON_DESC;

#[derive(sqlx::FromRow)]
struct GuildIdRow {
    guild_id: i64,
}

fn get_premium_guilds<'a>(
    conn: impl sqlx::PgExecutor<'a> + 'a,
    premium_user: serenity::UserId,
) -> BoxStream<'a, Result<GuildIdRow, sqlx::Error>> {
    sqlx::query_as("SELECT guild_id FROM guilds WHERE premium_user = $1")
        .bind(premium_user.get() as i64)
        .fetch(conn)
}

async fn get_premium_guild_count<'a>(
    conn: impl sqlx::PgExecutor<'a> + 'a,
    premium_user: serenity::UserId,
) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT count(*) FROM guilds WHERE premium_user = $1")
        .bind(premium_user.get() as i64)
        .fetch_one(conn)
        .await
}

/// Shows how you can help support TTS Bot's development and hosting!
#[poise::command(
    category = "Premium",
    prefix_command,
    slash_command,
    required_bot_permissions = "SEND_MESSAGES",
    aliases("purchase", "donate")
)]
pub async fn premium(ctx: Context<'_>) -> CommandResult {
    #[derive(serde::Deserialize)]
    struct PaymentLink<'a> {
        link: &'a str,
        kind: &'a str,
    }

    let data = ctx.data();
    let title_section = CreateSectionComponent::TextDisplay(CreateTextDisplay::new(
        "# TTS Bot Premium

Get access to the full TTS Bot feature set, including:
- Access to all TTS Modes, such as Google Cloud and Amazon Polly
- Real-time translation of TTS messages to a common language
- Personalization of TTS Bot with the `/set avatar` command",
    ));

    let resp_text = {
        let Some(premium_config) = &data.premium_config else {
            todo!()
        };

        let mut req_url = premium_config.patreon_service.clone();
        req_url.set_path(&aformat!("/links/{}", ctx.author().id));
        let resp = data.reqwest.get(req_url).send().await?;
        resp.error_for_status()?.text().await?
    };

    let links: Vec<PaymentLink<'_>> = serde_json::from_str(&resp_text)?;

    let buttons: Vec<CreateButton<'_>> = links
        .into_iter()
        .map(|link| CreateButton::new_link(link.link).label(format!("Subscribe via {}", link.kind)))
        .collect();

    ctx.send(
        CreateReply::new()
            .flags(MessageFlags::IS_COMPONENTS_V2)
            .components(&[CreateComponent::Container(
                CreateContainer::new(&[
                    CreateContainerComponent::Section(CreateSection::new(
                        std::slice::from_ref(&title_section),
                        CreateSectionAccessory::Thumbnail(CreateThumbnail::new(
                            CreateUnfurledMediaItem::new(&data.premium_avatar_url),
                        )),
                    )),
                    CreateContainerComponent::ActionRow(CreateActionRow::buttons(buttons)),
                ])
                .accent_colour(PREMIUM_NEUTRAL_COLOUR),
            )]),
    )
    .await?;

    Ok(())
}

/// Activates a server for TTS Bot Premium!
#[poise::command(
    category = "Premium",
    guild_only,
    prefix_command,
    slash_command,
    required_bot_permissions = "SEND_MESSAGES | EMBED_LINKS"
)]
pub async fn activate(ctx: Context<'_>) -> CommandResult {
    let guild_id = ctx.guild_id().unwrap();
    let data = ctx.data();

    if data.is_premium_simple(ctx.http(), guild_id).await? {
        ctx.say("Hey, this server is already premium!").await?;
        return Ok(());
    }

    let author = ctx.author();
    let linked_guilds = get_premium_guild_count(&data.pool, author.id).await?;
    let error_msg = match data.fetch_premium_info(ctx.http(), author.id).await? {
        Some(tier) => {
            if linked_guilds >= tier.entitled_servers.get().into() {
                Some(Cow::Owned(format!(
                    "Hey, you already have {linked_guilds} servers linked, you are only subscribed to the {} tier!",
                    tier.entitled_servers
                )))
            } else {
                None
            }
        }
        None => Some(Cow::Borrowed(
            "Hey, I don't think you are subscribed to TTS Bot Premium!",
        )),
    };

    if let Some(error_msg) = error_msg {
        let embed = CreateEmbed::default()
            .title("TTS Bot Premium")
            .description(error_msg)
            .thumbnail(data.premium_avatar_url.as_str(), TTS_PREMIUM_ICON_DESC)
            .colour(PREMIUM_NEUTRAL_COLOUR)
            .footer(CreateEmbedFooter::new(concat!(
                "If you have just subscribed to TTS Bot Premium, please wait up to an hour and try again!\n",
                "For support, please join the support server via `/invite`."
            )));

        ctx.send(CreateReply::default().embed(embed)).await?;
        return Ok(());
    }

    let author_id = author.id.get() as i64;
    data.userinfo_db.create_row(author_id).await?;
    data.guilds_db
        .set_one(guild_id.into(), "premium_user", &author_id)
        .await?;
    data.guilds_db
        .set_one(guild_id.into(), "voice_mode", &TTSMode::gCloud)
        .await?;

    ctx.say("Done! This server is now premium!").await?;

    let guild = ctx.cache().guild(guild_id);
    let guild_name = match guild.as_ref() {
        Some(g) => g.name.as_str(),
        None => "<Unknown>",
    };

    tracing::info!(
        "{} | {} linked premium to {} | {}, they had {} linked servers",
        author.tag(),
        author.id,
        guild_name,
        guild_id,
        linked_guilds
    );
    Ok(())
}

/// Lists all servers you activated for TTS Bot Premium
#[poise::command(
    category = "Premium",
    prefix_command,
    slash_command,
    required_bot_permissions = "SEND_MESSAGES | EMBED_LINKS"
)]
pub async fn list(ctx: Context<'_>) -> CommandResult {
    let data = ctx.data();
    let Some(premium_info) = data.fetch_premium_info(ctx.http(), ctx.author().id).await? else {
        ctx.say("I cannot confirm you are subscribed to premium, so you don't have any premium servers!").await?;
        return Ok(());
    };

    let mut premium_guilds = 0;
    let mut embed_desc = Cow::Borrowed("");
    let mut guilds = get_premium_guilds(&data.pool, ctx.author().id);
    while let Some(guild_row) = guilds.next().await {
        premium_guilds += 1;
        let guild_id = serenity::GuildId::new(guild_row?.guild_id as u64);
        if let Some(guild_ref) = ctx.cache().guild(guild_id) {
            writeln!(embed_desc.to_mut(), "- (`{guild_id}`) {}", guild_ref.name)?;
        } else {
            writeln!(embed_desc.to_mut(), "- (`{guild_id}`) **<Unknown>**")?;
        }
    }

    let author = ctx.author();
    let remaining_guilds = premium_info.entitled_servers.get() - premium_guilds;
    if embed_desc.is_empty() {
        embed_desc = Cow::Borrowed("None... set some servers with `/premium activate`!");
    }

    let footer = aformat!("You have {remaining_guilds} server(s) remaining for premium activation");
    let embed = CreateEmbed::new()
        .title("The premium servers you have activated:")
        .description(embed_desc)
        .colour(PREMIUM_NEUTRAL_COLOUR)
        .author(CreateEmbedAuthor::new(&*author.name).icon_url(author.face()))
        .footer(CreateEmbedFooter::new(footer.as_str()));

    ctx.send(CreateReply::default().embed(embed)).await?;
    Ok(())
}

/// Deactivates a server from TTS Bot Premium.
#[poise::command(
    category = "Premium",
    prefix_command,
    slash_command,
    required_bot_permissions = "SEND_MESSAGES | EMBED_LINKS"
)]
pub async fn deactivate(
    ctx: Context<'_>,
    #[autocomplete = "premium_guild_autocomplete"] server: serenity::GuildId,
) -> CommandResult {
    let guild_id = server;
    let data = ctx.data();
    let cache = ctx.cache();
    let author = ctx.author();

    let guild_row = data.guilds_db.get(guild_id.get() as i64).await?;
    let Some(premium_user) = guild_row.premium_user else {
        let msg = "The selected server isn't activated for premium, so I can't deactivate it!";
        ctx.send_ephemeral(msg).await?;
        return Ok(());
    };

    if premium_user != author.id {
        let msg = "You are not setup as the premium user for the selected server, so you cannot deactivate it!";
        ctx.send_ephemeral(msg).await?;
        return Ok(());
    }

    remove_premium(&data, guild_id).await?;

    if Some(guild_id) == ctx.guild_id() {
        let msg = "Deactivated premium from this server.";
        ctx.say(msg).await?;
    } else {
        let msg = if let Some(guild) = cache.guild(guild_id) {
            &*format!("Deactivated premium from: {}", guild.name)
        } else {
            "Deactivated premium from: <unknown>"
        };

        ctx.send_ephemeral(msg).await?;
    }

    Ok(())
}

async fn premium_guild_autocomplete<'a>(
    ctx: Context<'a>,
    name: &'a str,
) -> serenity::CreateAutocompleteResponse<'a> {
    let data = ctx.data();
    let cache = ctx.cache();

    let mut choices = Vec::new();
    let mut guilds = get_premium_guilds(&data.pool, ctx.author().id);
    while let Some(Ok(guild_row)) = guilds.next().await {
        let guild_id = serenity::GuildId::new(guild_row.guild_id as u64);
        let Some(guild_name) = cache.guild(guild_id).map(|g| g.name.to_string()) else {
            continue;
        };

        let guild_name_lower = guild_name.to_lowercase();
        let value = serenity::AutocompleteValue::String(Cow::Owned(guild_id.to_string()));
        let choice = serenity::AutocompleteChoice::new(guild_name, value);
        choices.push((guild_name_lower, choice));
    }

    let name_lower = name.to_lowercase();
    choices.sort_by_cached_key(|(guild_name_lower, _)| {
        strsim::levenshtein(guild_name_lower, &name_lower)
    });

    let choices: Vec<_> = choices.into_iter().map(|(_, choice)| choice).collect();
    serenity::CreateAutocompleteResponse::new().set_choices(choices)
}

pub fn commands() -> [Command; 1] {
    [Command {
        subcommands: vec![
            Command {
                name: "info".into(),
                ..premium()
            },
            list(),
            activate(),
            deactivate(),
        ],
        ..premium()
    }]
}
