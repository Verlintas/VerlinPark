//! Read-only and reconciliation RPC surfaces for session effect receipts.
//! Kept out of the session router so that file stays under the module-size
//! governance bound.

use super::*;

pub(super) async fn handle(
    state: &AppState,
    id: Option<serde_json::Value>,
    request: &RpcRequest,
) -> Option<RpcResponse> {
    match request.method.as_str() {
        "session.effects" => {
            let params = match parse_params::<SessionEffectsParams>(request.params.clone()) {
                Ok(params) => params,
                Err(response) => return Some(response_with_id(id, response)),
            };
            let include_settled = params.include_settled.unwrap_or(true);
            Some(
                match state
                    .engine
                    .session_effects(
                        &params.session_id,
                        params.task_id.as_deref(),
                        include_settled,
                        params.limit.unwrap_or(100),
                    )
                    .await
                {
                    Ok(result) => RpcResponse::success(id, result),
                    Err(error) => effect_error(id, error),
                },
            )
        }
        "session.effects.guide" => {
            let params = match parse_params::<EffectGuideParams>(request.params.clone()) {
                Ok(params) => params,
                Err(response) => return Some(response_with_id(id, response)),
            };
            Some(
                match state
                    .engine
                    .effect_guide(&params.session_id, params.task_id.as_deref(), 100)
                    .await
                {
                    Ok(result) => RpcResponse::success(id, result),
                    Err(error) => effect_error(id, error),
                },
            )
        }
        _ => None,
    }
}
