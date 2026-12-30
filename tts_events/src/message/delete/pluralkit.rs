use aformat::aformat;
use reqwest::{
    StatusCode,
    header::{AUTHORIZATION, USER_AGENT},
};
use serenity::all as serenity;

use tts_core::{
    opt_ext::OptionTryUnwrap as _,
    structs::{Data, PluralkitConfig, Result},
    version,
};

pub(crate) const PK_USER_ID: serenity::UserId = serenity::UserId::new(466378653216014359);
pub(super) async fn is_proxy_delete(
    ctx: &serenity::Context,
    data: &Data,
    guild_id: serenity::GuildId,
    message_id: serenity::MessageId,
) -> Result<bool> {
    let Some(config) = &data.pluralkit_config else {
        return Ok(false);
    };

    if is_pluralkit_in_guild(ctx, data, guild_id).await? {
        let bot_id = ctx.cache.current_user().id;
        check_proxy_delete(data, config, bot_id, message_id).await
    } else {
        Ok(false)
    }
}

async fn is_pluralkit_in_guild(
    ctx: &serenity::Context,
    data: &Data,
    guild_id: serenity::GuildId,
) -> Result<bool> {
    if let Some(pluralkit_in_guild) = data.pluralkit_guild_status.get(&guild_id) {
        return Ok(*pluralkit_in_guild);
    }

    let pluralkit_in_guild = check_pluralkit_in_guild(ctx, guild_id).await?;
    data.pluralkit_guild_status
        .insert(guild_id, pluralkit_in_guild);
    Ok(pluralkit_in_guild)
}

async fn check_pluralkit_in_guild(
    ctx: &serenity::Context,
    guild_id: serenity::GuildId,
) -> Result<bool> {
    let is_in_cache = {
        let guild = ctx.cache.guild(guild_id).try_unwrap()?;
        guild.members.contains_key(&PK_USER_ID)
    };

    if is_in_cache {
        return Ok(true);
    }

    let result = ctx.http.get_member(guild_id, PK_USER_ID).await;
    if let Err(err) = result {
        if let serenity::Error::Http(serenity::HttpError::UnsuccessfulRequest(err)) = &err
            && err.status_code == StatusCode::NOT_FOUND
        {
            Ok(false)
        } else {
            Err(err.into())
        }
    } else {
        Ok(true)
    }
}

async fn check_proxy_delete(
    data: &Data,
    config: &PluralkitConfig,
    bot_id: serenity::UserId,
    message_id: serenity::MessageId,
) -> Result<bool> {
    let url = aformat!("https://api.pluralkit.me/v2/messages/{message_id}");
    let version_hash = version::readable();

    let result = data
        .reqwest
        .get(&*url)
        .header(USER_AGENT, &*aformat!("TTS Bot/{version_hash} ({bot_id})"))
        .header(AUTHORIZATION, &*config.token)
        .header("x-pluralkit-app", &*config.app_token)
        .timeout(std::time::Duration::from_millis(500))
        .send()
        .await;

    match result.map(|response| response.status()) {
        Ok(StatusCode::OK) => {
            data.analytics.log("pluralkit_proxy_delete".into(), false);
            Ok(true)
        }
        Ok(StatusCode::NOT_FOUND) => {
            data.analytics.log("pluralkit_proxy_miss".into(), false);
            Ok(false)
        }
        Ok(StatusCode::TOO_MANY_REQUESTS) => {
            tracing::warn!("Time to ask for a Pluralkit RL increase");
            data.analytics.log("pluralkit_proxy_rl".into(), false);
            Ok(false)
        }
        Ok(other) => {
            data.analytics.log("pluralkit_proxy_unknown".into(), false);
            Err(anyhow::anyhow!("Unknown response from PK: {other}"))
        }
        // Timeout, common currently, do not log error except for analytics.
        Err(err) if err.is_timeout() => {
            data.analytics.log("pluralkit_proxy_timeout".into(), false);
            Ok(false)
        }
        Err(err) => {
            data.analytics.log("pluralkit_proxy_err".into(), false);
            Err(err.into())
        }
    }
}
