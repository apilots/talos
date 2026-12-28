//! Idle checkout changes reuse the existing attachment and replay lock.
use super::*;

impl AcpSession {
    pub(super) async fn relocate_checkout(
        &self,
        placement: agent_protocol::acp_binding::NativePlacement,
    ) -> AgentResult<Option<agent_protocol::acp_binding::NativeMove>> {
        let _inspection = self.inspection.write().await;
        use agent_protocol::acp_binding::NativePlacement;
        if matches!(placement, NativePlacement::Detach) {
            let _detached = self.detach_for_replay().await?;
            return Ok(None);
        }
        let store = self.provider.bindings.as_ref();
        let Some(mut prior) = Binding::load(store, &self.binding_key).await? else {
            return Ok(None);
        };
        self.check_binding_policy(&prior)?;
        let connection = self.handle().await?;
        if !connection.supports_move(self.context.provider_kind)
            || self.context.session_kind != talos_types::SessionKind::Standard
        {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "This adapter cannot switch worktrees with verified history.",
            ));
        }
        let (turn, target, check) = match placement {
            NativePlacement::Check { turn, target } => (turn, target, true),
            NativePlacement::Transfer { turn, target } => (turn, target, false),
            NativePlacement::Detach => unreachable!(),
        };
        let mut state = self.detach_for_replay().await?;
        let recovering = prior.moving_to.is_some();
        if recovering && target != prior.cwd {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Restore the original checkout before requesting another move.",
            ));
        }
        let fork = self.context.provider_kind != talos_types::AgentProviderKind::Antigravity;
        let boundary = if fork && !recovering {
            Some(crate::native::move_boundary(&connection, &prior, &turn).await?)
        } else {
            None
        };
        let transcript = if !fork && !recovering {
            Some(crate::native::load_transcript(&connection, &prior.session_id, &prior.cwd).await?)
        } else {
            None
        };
        // Preflight before Git creation. Recheck at transfer under the same replay lock.
        if check {
            return Ok(None);
        }
        // Park the old attachment before sending a request whose response could be lost.
        if !recovering {
            prior.moving_to = Some(target.clone());
            prior.save(store, &self.binding_key).await?;
        }
        let expected = prior.encode()?;
        let mut next = prior;
        next.revision += 1;
        next.context = Default::default();
        next.moving_to = None;
        if let Some((cursor, last)) = boundary {
            crate::native::move_fork(&connection, &mut next, &target, turn, cursor, last).await?;
        }
        if let Some(expected) = transcript {
            if crate::native::load_transcript(&connection, &next.session_id, &target).await?
                != expected
            {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "The reopened session history changed.",
                ));
            }
        }
        next.cwd = target;
        // Both a V1 same-ID move and a V2 fork must attach at the destination.
        // A failed database commit leaves a different revision, never a reusable handle.
        let live = self.resume_native(connection, &next).await?;
        *state = Some(live);
        Ok(Some(agent_protocol::acp_binding::NativeMove {
            key: self.binding_key.clone(),
            expected,
            candidate: next.encode()?,
        }))
    }
}
