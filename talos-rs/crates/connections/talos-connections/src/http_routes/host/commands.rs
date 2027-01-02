//! Negotiated per-Computer Tunnel transitions.
use super::*;
use talos_types::computer_routes::ConnectorCommandAction;

fn restore_node_checkpoint(
    control: &RouteControl,
    authority_epoch: &str,
    node_id: &str,
    allocation_id: Option<&str>,
    checkpoint: &crate::store::CommandCheckpoint,
) {
    let mut cmds = control.commands.lock().expect("connector commands");
    if let Some(allocation_id) = allocation_id {
        cmds.restore_checkpoint(
            authority_epoch,
            node_id,
            allocation_id,
            checkpoint.epoch,
            checkpoint.retired_through,
        );
    } else if checkpoint.epoch > 0 {
        cmds.restore_checkpoint(authority_epoch, node_id, "", checkpoint.epoch, 0);
    }
    for (tombstoned_alloc, retired_through) in &checkpoint.tombstones {
        cmds.restore_checkpoint(
            authority_epoch,
            node_id,
            tombstoned_alloc,
            checkpoint.epoch,
            *retired_through,
        );
    }
}

pub(super) async fn sync_tunnel_state_from_host(
    server: &ConnectionsServer,
    control: &RouteControl,
    auth: &talos_types::ConnectionAuth,
    owner_user_id: &str,
    req: &HostRouteStateRequest,
    fence_req: &RouteStateRequestFenceHeaders,
) -> TalosResult<(u64, DesiredConnectorState, RouteStateResponseFenceHeaders)> {
    let Some(mgr) = (control.public_forwarder() == PublicForwarderKind::Cloudflare)
        .then(|| control.tunnel_lifecycle())
        .flatten()
    else {
        return Ok((0, DesiredConnectorState::None, Default::default()));
    };

    let node_id = auth.node_id.as_str();
    let negotiated = fence_req.protocol_version.is_some();
    let lease_tag = compute_lease_tag(node_id, &auth.token);
    let authority_epoch = control.authority_epoch();
    let mut generation = 0;
    let last_epoch;
    let initial_allocation;
    let mut short_circuit: Option<(u64, DesiredConnectorState, RouteStateResponseFenceHeaders)> =
        None;

    // Linearize persisted readiness/disconnect transitions, host_states.tunnel_disconnected_rev,
    // and authority disconnect/drain fencing under strict lock order:
    // directory.lock_lifecycle -> mgr.node_lock.
    // `desired_host_state` (which acquires mgr.node_lock internally and may perform provider I/O)
    // is kept strictly OUTSIDE this locked section.
    {
        let _lifecycle = server.directory().lock_lifecycle(node_id).await;
        let node_lock = mgr.node_lock(node_id);
        let _node_guard = node_lock.lock().await;

        let (live_owner, _lease_exp, lease_cancel) = server
            .directory()
            .authenticate_live_lease_in_memory(auth)
            .await?;
        if live_owner != owner_user_id || lease_cancel.is_cancelled() {
            return Err(TalosError::new(
                ErrorCode::Unauthenticated,
                "Computer lease has been cancelled.",
            ));
        }
        let is_current_incarnation = control
            .host_state_snapshot(node_id)
            .is_some_and(|s| s.host_incarnation == req.host_incarnation);
        if !is_current_incarnation {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Host route-state incarnation has been superseded.",
            ));
        }

        let _ = mgr
            .register_host_recovery(owner_user_id, node_id, req.recovery_capable)
            .await?;

        report_tunnel_activities(control, owner_user_id, node_id, &req.activities).await?;

        let raw_binding = server
            .directory()
            .store()
            .get_route_binding(node_id)
            .await?;
        let owned = raw_binding.filter(|b| b.owner_user_id == owner_user_id);
        initial_allocation = owned.as_ref().map(|b| b.allocation_id.clone());
        if let Some(binding) = owned {
            let revision = binding.revision;
            let allocation_id = binding.allocation_id.as_str();
            let checkpoint = server
                .directory()
                .store()
                .command_checkpoint(&binding)
                .await?;
            generation = checkpoint.generation;
            last_epoch = checkpoint.epoch;
            if negotiated {
                restore_node_checkpoint(
                    control,
                    &authority_epoch,
                    node_id,
                    Some(allocation_id),
                    &checkpoint,
                );
            } else if checkpoint.epoch > 0 {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "Negotiated connector commands are required for this Computer.",
                ));
            }
            if checkpoint.stopped && binding.state == RouteBindingState::Starting {
                return Ok((
                    revision,
                    DesiredConnectorState::None,
                    RouteStateResponseFenceHeaders::v1(None),
                ));
            }
            match binding.state {
                RouteBindingState::Starting | RouteBindingState::Ready => {
                    let ready_acked = req.reported_public_readiness == Some(RouteReadiness::Ready)
                        && if negotiated {
                            control
                                .commands
                                .lock()
                                .expect("connector commands")
                                .accept_running_ack(
                                    &authority_epoch,
                                    node_id,
                                    &req.host_incarnation,
                                    &lease_tag,
                                    allocation_id,
                                    generation,
                                    revision,
                                    fence_req.command_ack.as_ref(),
                                )
                        } else {
                            req.acknowledged_desired_revision == Some(revision)
                        };
                    if ready_acked {
                        let outcome = mgr
                            .publish_host_readiness(HostReadinessReport {
                                owner_user_id: owner_user_id.to_owned(),
                                node_id: node_id.to_owned(),
                                revision,
                                allocation_id: allocation_id.to_owned(),
                                connector_incarnation: req.host_incarnation.clone(),
                                recovery_capable: req.recovery_capable,
                            })
                            .await?;
                        if outcome == PublishReadinessOutcome::Published {
                            let mut states = control.host_states.write().expect("host states lock");
                            if let Some(state) = states.get_mut(node_id).filter(|s| {
                                !s.lease_cancel.is_cancelled()
                                    && s.host_incarnation == req.host_incarnation
                                    && s.tunnel_disconnected_rev == Some(revision)
                            }) {
                                state.tunnel_disconnected_rev = None;
                            }
                        }
                    } else if req
                        .reported_public_readiness
                        .is_some_and(|readiness| readiness != RouteReadiness::Ready)
                        && (!negotiated
                            || control
                                .commands
                                .lock()
                                .expect("connector commands")
                                .matches_running_failure(
                                    &authority_epoch,
                                    node_id,
                                    &lease_tag,
                                    &req.host_incarnation,
                                    fence_req.command_ack.as_ref(),
                                ))
                        && req
                            .acknowledged_desired_revision
                            .is_none_or(|ack| ack == revision)
                    {
                        let disconnected = mgr
                            .report_host_disconnected(owner_user_id, node_id, revision)
                            .await?;
                        if disconnected {
                            let mut states = control.host_states.write().expect("host states lock");
                            if let Some(state) = states.get_mut(node_id).filter(|s| {
                                !s.lease_cancel.is_cancelled()
                                    && s.host_incarnation == req.host_incarnation
                            }) {
                                state.tunnel_disconnected_rev = Some(revision);
                            }
                            drop(states);
                            control.authority().fence_binding_disconnect(
                                node_id,
                                &req.host_incarnation,
                                allocation_id,
                                RouteKind::Tunnel,
                                revision,
                            );
                        }
                    }
                }
                RouteBindingState::Draining if negotiated => {
                    let decision = control
                        .commands
                        .lock()
                        .expect("connector commands")
                        .process_draining_ack(ServerDrainAckInput {
                            authority_epoch: &authority_epoch,
                            node_id,
                            host_incarnation: &req.host_incarnation,
                            lease_tag: &lease_tag,
                            allocation_id,
                            allocation_generation: generation,
                            binding_revision: revision,
                            store_activity_generation: binding.activity_generation,
                            store_pending_work: binding.pending_work_count,
                            store_active_work: binding.active_work_count,
                            ack: fence_req.command_ack.as_ref(),
                        })
                        .map_err(TalosError::from)?;
                    match decision {
                        ServerDrainAckDecision::AbortOnLiveWork {
                            activity_generation,
                            remaining_work,
                        } => {
                            ack_host_drain(mgr, &binding, activity_generation, remaining_work)
                                .await?;
                        }
                        ServerDrainAckDecision::RetireAndIssueStop { stop_command } => {
                            control.authority().retire_binding_revision(
                                node_id,
                                &req.host_incarnation,
                                allocation_id,
                                RouteKind::Tunnel,
                                revision,
                            );
                            short_circuit = Some((
                                revision,
                                DesiredConnectorState::None,
                                RouteStateResponseFenceHeaders::v1(Some(stop_command)),
                            ));
                        }
                        ServerDrainAckDecision::ConfirmedStop
                        | ServerDrainAckDecision::AlreadyStopped => {
                            if mgr.finish_retained_stop(&binding).await? {
                                return Ok((
                                    revision,
                                    DesiredConnectorState::None,
                                    RouteStateResponseFenceHeaders::v1(None),
                                ));
                            }
                            ack_host_drain(mgr, &binding, binding.activity_generation, 0).await?;
                        }
                        ServerDrainAckDecision::NoAction => {}
                    }
                }
                RouteBindingState::Draining => {
                    control
                        .commands
                        .lock()
                        .expect("connector commands")
                        .mark_legacy_retired(&authority_epoch, node_id, allocation_id, revision);
                    control.authority().retire_binding_revision(
                        node_id,
                        &req.host_incarnation,
                        allocation_id,
                        RouteKind::Tunnel,
                        revision,
                    );
                    if req.acknowledged_desired_revision == Some(revision) {
                        let (act_gen, remaining) = tunnel_drain_work(&req.activities, revision);
                        ack_host_drain(mgr, &binding, act_gen, remaining).await?;
                    }
                }
                RouteBindingState::Provisioning | RouteBindingState::Retired => {}
            }
        } else {
            let checkpoint = server
                .directory()
                .store()
                .orphan_command_checkpoint(node_id)
                .await?;
            last_epoch = checkpoint.epoch;
            if negotiated {
                restore_node_checkpoint(control, &authority_epoch, node_id, None, &checkpoint);
            } else if checkpoint.epoch > 0 {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "Negotiated connector commands are required for this Computer.",
                ));
            }
        }

        if negotiated && short_circuit.is_none() {
            let raw_current = server
                .directory()
                .store()
                .get_route_binding(node_id)
                .await?;
            let snapshot = match raw_current {
                Some(b) if b.owner_user_id != owner_user_id => (b.state
                    == RouteBindingState::Retired)
                    .then_some(FencedBindingSnapshot::RetiredOrNone),
                other => binding_to_fast_snapshot(other, generation),
            };
            if let Some(snapshot) = snapshot {
                short_circuit = control
                    .commands
                    .lock()
                    .expect("connector commands")
                    .resolve_fast_path(
                        &authority_epoch,
                        node_id,
                        &req.host_incarnation,
                        &lease_tag,
                        snapshot,
                        fence_req.connector_state.as_ref(),
                    )
                    .map_err(TalosError::from)?;
            }
        }
        if let Some(result) = short_circuit {
            if let Some(cmd) = &result.2.command {
                if cmd.command_epoch > last_epoch {
                    server
                        .directory()
                        .store()
                        .save_command(node_id, owner_user_id, cmd)
                        .await?;
                }
                if cmd.action == ConnectorCommandAction::Stop {
                    control.authority().retire_binding_revision(
                        node_id,
                        &req.host_incarnation,
                        &cmd.allocation_id,
                        RouteKind::Tunnel,
                        cmd.binding_revision,
                    );
                }
            }
            return Ok(result);
        }
    }

    let desired = match mgr.desired_host_state(owner_user_id, node_id).await? {
        Some(DesiredHostTunnelState::Run {
            revision,
            allocation_id,
            hostname,
            connector_credential,
            ..
        }) => FencedDesiredTunnel::Run {
            generation,
            revision,
            allocation_id,
            origin: format!("https://{hostname}"),
            connector_token: connector_credential,
        },
        Some(DesiredHostTunnelState::Drain {
            revision,
            allocation_id,
        }) => FencedDesiredTunnel::Drain {
            generation,
            revision,
            allocation_id,
        },
        None => FencedDesiredTunnel::None,
    };
    // Provider I/O ran without the lifecycle locks. Never deliver a recovered
    // credential after a lease or binding has been replaced in the meantime.
    let _lifecycle = server.directory().lock_lifecycle(node_id).await;
    let node_lock = mgr.node_lock(node_id);
    let _guard = node_lock.lock().await;
    server
        .directory()
        .authenticate_live_lease_in_memory(auth)
        .await?;
    require_published_incarnation(control, node_id, &req.host_incarnation)?;
    // Revalidate the command fence as well as the provider result. Another
    // pull can replace an allocation or advance its epoch during recovery.
    let store = server.directory().store();
    let current = store
        .get_route_binding(node_id)
        .await?
        .filter(|b| b.owner_user_id == owner_user_id);
    let valid = match (&desired, &current) {
        (
            FencedDesiredTunnel::Run {
                revision,
                allocation_id,
                ..
            },
            Some(b),
        ) => {
            b.revision == *revision
                && b.allocation_id == *allocation_id
                && matches!(
                    b.state,
                    RouteBindingState::Ready | RouteBindingState::Starting
                )
        }
        (
            FencedDesiredTunnel::Drain {
                revision,
                allocation_id,
                ..
            },
            Some(b),
        ) => {
            b.revision == *revision
                && b.allocation_id == *allocation_id
                && b.state == RouteBindingState::Draining
        }
        (FencedDesiredTunnel::None, _) => true,
        _ => false,
    };
    let changed = || {
        TalosError::new(
            ErrorCode::Conflict,
            "Connector binding changed during recovery.",
        )
    };
    if !valid || current.as_ref().map(|b| &b.allocation_id) != initial_allocation.as_ref() {
        return Err(changed());
    }
    if let Some(b) = &current {
        let checkpoint = store.command_checkpoint(b).await?;
        if checkpoint.generation != generation || checkpoint.epoch != last_epoch {
            return Err(changed());
        }
    } else if store.orphan_command_checkpoint(node_id).await?.epoch != last_epoch {
        return Err(changed());
    }
    let result = control
        .commands
        .lock()
        .expect("connector commands")
        .wrap_final_desired(
            FencedHostContext {
                authority_epoch: &authority_epoch,
                node_id,
                host_incarnation: &req.host_incarnation,
                lease_tag: &lease_tag,
            },
            negotiated,
            desired,
        )
        .map_err(TalosError::from)?;
    if let Some(cmd) = &result.2.command {
        if cmd.command_epoch > last_epoch {
            server
                .directory()
                .store()
                .save_command(node_id, owner_user_id, cmd)
                .await?;
        }
        if cmd.action == ConnectorCommandAction::Stop {
            control.authority().retire_binding_revision(
                node_id,
                &req.host_incarnation,
                &cmd.allocation_id,
                RouteKind::Tunnel,
                cmd.binding_revision,
            );
        }
    }
    Ok(result)
}

async fn ack_host_drain(
    mgr: &crate::provisioning::TunnelLifecycleManager,
    binding: &crate::store::StoredRouteBinding,
    activity_generation: u64,
    remaining_work: u64,
) -> TalosResult<()> {
    let _ = mgr
        .acknowledge_host_drain(HostDrainAck {
            owner_user_id: binding.owner_user_id.clone(),
            node_id: binding.node_id.clone(),
            revision: binding.revision,
            allocation_id: binding.allocation_id.clone(),
            activity_generation,
            remaining_work,
        })
        .await?;
    Ok(())
}

fn binding_to_fast_snapshot(
    binding: Option<crate::store::StoredRouteBinding>,
    generation: u64,
) -> Option<FencedBindingSnapshot> {
    let Some(b) = binding else {
        return Some(FencedBindingSnapshot::RetiredOrNone);
    };
    match b.state {
        RouteBindingState::Starting | RouteBindingState::Ready
            if b.tunnel_id.is_some() && b.hostname.is_some() =>
        {
            Some(FencedBindingSnapshot::Active {
                generation,
                allocation_id: b.allocation_id,
                revision: b.revision,
            })
        }
        RouteBindingState::Draining => Some(FencedBindingSnapshot::Draining {
            generation,
            allocation_id: b.allocation_id,
            revision: b.revision,
            activity_generation: b.activity_generation,
        }),
        RouteBindingState::Retired => Some(FencedBindingSnapshot::RetiredOrNone),
        _ => None,
    }
}

pub(super) async fn report_tunnel_activities(
    control: &RouteControl,
    owner_user_id: &str,
    node_id: &str,
    activities: &[RouteBindingActivity],
) -> TalosResult<()> {
    let Some(mgr) = (control.public_forwarder() == PublicForwarderKind::Cloudflare)
        .then(|| control.tunnel_lifecycle())
        .flatten()
    else {
        return Ok(());
    };
    for a in activities
        .iter()
        .filter(|a| a.kind == RouteKind::Tunnel && a.binding_revision > 0)
    {
        let _ = mgr
            .report_host_activity(HostActivityReport {
                owner_user_id: owner_user_id.to_owned(),
                node_id: node_id.to_owned(),
                revision: a.binding_revision,
                activity_generation: a.activity_generation,
                pending_tunnel_work: u64::from(a.pending_count),
                active_tunnel_work: u64::from(a.active_count),
            })
            .await?;
    }
    Ok(())
}

fn tunnel_drain_work(activities: &[RouteBindingActivity], revision: u64) -> (u64, u64) {
    activities
        .iter()
        .filter(|a| a.kind == RouteKind::Tunnel && a.binding_revision == revision)
        .fold((0u64, 0u64), |(max_gen, rem), a| {
            (
                max_gen.max(a.activity_generation),
                rem.saturating_add(u64::from(a.pending_count))
                    .saturating_add(u64::from(a.active_count)),
            )
        })
}
