use aformat::{ToArrayString, aformat, astr};
use anyhow::bail;

use poise::serenity_prelude as serenity;
use serenity::{
    CollectComponentInteractions, ComponentInteractionDataKind, Permissions, builder::*,
    small_fixed_array::FixedString,
};

use tts_core::{
    common::{confirm_dialog, random_footer},
    opt_ext::OptionTryUnwrap as _,
    require_guild,
    structs::{CommandResult, Context, Result},
    traits::PoiseContextExt as _,
};

use crate::{REQUIRED_SETUP_PERMISSIONS, TTS_PFP_DESC};

fn can_send_generic(permissions: Permissions) -> bool {
    (REQUIRED_SETUP_PERMISSIONS - permissions).is_empty()
}

fn can_send(
    guild: &serenity::Guild,
    channel: &serenity::GuildChannel,
    member: &serenity::Member,
) -> bool {
    can_send_generic(guild.user_permissions_in(channel, member))
}

fn can_send_partial(
    guild: &serenity::Guild,
    channel: &serenity::GuildChannel,
    user_id: serenity::UserId,
    partial_member: &serenity::PartialMember,
) -> bool {
    can_send_generic(guild.partial_member_permissions_in(channel, user_id, partial_member))
}

struct ChannelMenuEntry {
    id: serenity::ChannelId,
    id_str: <u64 as ToArrayString>::ArrayString,
    name: FixedString<u16>,
    position: u16,
    has_webhook_perms: bool,
}

fn get_eligible_channels(
    ctx: Context<'_>,
    guild: &serenity::Guild,
    bot_member: &serenity::Member,
) -> Result<Vec<ChannelMenuEntry>> {
    let author_can_send: &dyn Fn(_) -> _ = match ctx {
        Context::Application(poise::ApplicationContext { interaction, .. }) => {
            let author_member = interaction.invoker.member().try_unwrap()?;
            &|c| can_send(guild, c, author_member)
        }
        Context::Prefix(poise::PrefixContext { msg, .. }) => {
            let author_member = msg.member.as_deref().try_unwrap()?;
            &|c| can_send_partial(guild, c, msg.author.id, author_member)
        }
    };

    let channels = guild
        .viewable_channels
        .iter()
        .filter(|c| c.base.kind == serenity::ChannelType::Text && author_can_send(c))
        .map(|c| ChannelMenuEntry {
            id: c.id,
            id_str: c.id.to_arraystring(),
            name: c.base.name.clone(),
            position: c.position,
            has_webhook_perms: guild.user_permissions_in(c, bot_member).manage_webhooks(),
        })
        .collect();

    Ok(channels)
}

async fn show_channel_select_menu(
    ctx: Context<'_>,
    mut text_channels: Vec<ChannelMenuEntry>,
) -> Result<Option<(serenity::ChannelId, bool)>> {
    if text_channels.is_empty() {
        ctx.say("**Error**: This server doesn't have any text channels that we both have Read/Send Messages in!").await?;
        return Ok(None);
    } else if text_channels.len() >= (25 * 5) {
        ctx.say("**Error**: This server has too many text channels to show in a menu! Please run `/setup #channel`").await?;
        return Ok(None);
    }

    text_channels.sort_by(|c1, c2| Ord::cmp(&c1.position, &c2.position));

    let builder = poise::CreateReply::default()
        .ephemeral(true)
        .content("Select a channel!")
        .components(generate_channel_select(&text_channels));

    let reply = ctx.send(builder).await?;
    let reply_message = reply.message().await?;
    let interaction = reply_message
        .id
        .collect_component_interactions(ctx.serenity_context())
        .timeout(std::time::Duration::from_mins(5))
        .author_id(ctx.author().id)
        .await;

    let Some(interaction) = interaction else {
        // The timeout was hit
        return Ok(None);
    };

    interaction.defer(ctx.http()).await?;

    let ComponentInteractionDataKind::StringSelect { values } = &interaction.data.kind else {
        bail!("Expected a string value")
    };

    let selected_id: serenity::ChannelId = values[0].parse()?;
    let selected_entry = text_channels
        .into_iter()
        .find(|entry| entry.id == selected_id)
        .unwrap();

    Ok(Some((selected_id, selected_entry.has_webhook_perms)))
}

fn generate_channel_select(text_channels: &[ChannelMenuEntry]) -> Vec<CreateComponent<'_>> {
    text_channels
        .chunks(25)
        .enumerate()
        .map(|(i, chunked_channels)| {
            CreateComponent::ActionRow(CreateActionRow::SelectMenu(CreateSelectMenu::new(
                format!("select::channels::{i}"),
                CreateSelectMenuKind::String {
                    options: chunked_channels
                        .iter()
                        .map(|entry| CreateSelectMenuOption::new(&*entry.name, &*entry.id_str))
                        .collect(),
                },
            )))
        })
        .collect::<Vec<_>>()
}

/// Setup the bot to read messages from the given channel
#[poise::command(
    guild_only,
    category = "Settings",
    prefix_command,
    slash_command,
    required_permissions = "ADMINISTRATOR",
    required_bot_permissions = "SEND_MESSAGES | EMBED_LINKS"
)]
pub async fn setup(
    ctx: Context<'_>,
    #[description = "The channel for the bot to read messages from"]
    #[channel_types("Text")]
    channel_id: Option<serenity::GenericChannelId>,
) -> CommandResult {
    let data = ctx.data();
    let author = ctx.author();
    let guild_id = ctx.guild_id().unwrap();

    let (bot_user_id, ref bot_user_name, bot_user_face) = {
        let current_user = ctx.cache().current_user();
        (
            current_user.id,
            current_user.name.clone(),
            current_user.face(),
        )
    };

    let (channel_id, has_webhook_perms, can_see) = if let Some(channel_id) = channel_id {
        let guild = require_guild!(ctx);
        let bot_member = guild.members.get(&bot_user_id).try_unwrap()?;
        if let Some(channel) = guild.viewable_channels.get(&channel_id.expect_channel()) {
            let chan_perms = guild.user_permissions_in(channel, bot_member);
            (channel.id, chan_perms.manage_webhooks(), true)
        } else {
            (channel_id.expect_channel(), false, false)
        }
    } else {
        let text_channels = {
            let guild = require_guild!(ctx);
            let bot_member = guild.members.get(&bot_user_id).try_unwrap()?;

            get_eligible_channels(ctx, &guild, bot_member)?
        };

        if let Some((channel_id, has_webhook_perms)) =
            show_channel_select_menu(ctx, text_channels).await?
        {
            (channel_id, has_webhook_perms, true)
        } else {
            return Ok(());
        }
    };

    if !can_see {
        let msg = aformat!(
            "You selected a channel that I cannot read, please give me the 'Read Messages' permission in <#{channel_id}>."
        );

        ctx.send_error(&*msg).await?;
        return Ok(());
    }

    data.guilds_db
        .set_one(guild_id.into(), "channel", &(channel_id.get() as i64))
        .await?;
    ctx.send(
        poise::CreateReply::default().embed(
            serenity::CreateEmbed::default()
                .title(aformat!("{bot_user_name} has been setup!").as_str())
                .thumbnail(&bot_user_face, TTS_PFP_DESC)
                .description(
                    aformat!(
                        "TTS Bot will now accept commands and read from <#{channel_id}>.\n{}"
                        astr!("Just do `/join` and start talking!")
                    )
                    .as_str(),
                )
                .footer(serenity::CreateEmbedFooter::new(random_footer(
                    &data.config.main_server_invite,
                    bot_user_id,
                )))
                .author(serenity::CreateEmbedAuthor::new(&*author.name).icon_url(author.face())),
        ),
    )
    .await?;

    let poise::Context::Application(_) = ctx else {
        return Ok(());
    };

    if !has_webhook_perms {
        return Ok(());
    }

    let Some(confirmed) = confirm_dialog(
        ctx,
        "Would you like to set up TTS Bot update announcements for the setup channel?",
        "Yes",
        "No",
    )
    .await?
    else {
        return Ok(());
    };

    let reply = if confirmed {
        let announcements = data.config.announcements_channel;
        announcements.follow(ctx.http(), channel_id).await?;

        "Set up update announcements in this channel!"
    } else {
        "Okay, didn't set up update announcements."
    };

    ctx.send(poise::CreateReply::default().content(reply).ephemeral(true))
        .await?;

    Ok(())
}
