package love.talos.android

import android.content.Context
import android.net.ConnectivityManager
import android.net.LinkProperties
import android.net.Network
import android.net.NetworkCapabilities
import java.net.InetAddress
import java.net.URI
import love.talos.sdk.LanAccessChecker
import love.talos.sdk.LanAccessDecision
import love.talos.sdk.TalosClient
import love.talos.storage.DeviceVault
import love.talos.storage.SigningKeys

internal fun accountModel(context: Context): AccountModel {
    val network = context.getSystemService(ConnectivityManager::class.java)
    val client = TalosClient.production(SigningKeys(context), LanAccessChecker { origin, _ ->
        network.localAccess(origin)
    })
    val model = AccountModel(client, DeviceVault(context))
    val observer = object : ConnectivityManager.NetworkCallback() {
        override fun onAvailable(network: Network) = client.onNetworkChanged()
        override fun onLost(network: Network) = client.onNetworkChanged()
        override fun onLinkPropertiesChanged(network: Network, properties: LinkProperties) = client.onNetworkChanged()
    }
    network.registerDefaultNetworkCallback(observer)
    model.addCloseable(AutoCloseable {
        network.unregisterNetworkCallback(observer)
        client.retainSession(null)
    })
    return model
}

// The SDK validates the advertised private IP literal before invoking this hook.
private fun ConnectivityManager.localAccess(origin: String): LanAccessDecision {
    val unavailable = LanAccessDecision.NO_LOCAL_ROUTE
    val current = activeNetwork ?: return unavailable
    val caps = getNetworkCapabilities(current) ?: return unavailable
    if (!caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) &&
        !caps.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET)) return unavailable
    val host = URI(origin).host?.removeSurrounding("[", "]") ?: return unavailable
    if (host.isEmpty() || host.any { it !in "0123456789abcdefABCDEF:." } ||
        (':' !in host && host.any { it !in "0123456789." })) return unavailable
    val address = InetAddress.getByName(host)
    val local = getLinkProperties(current)?.routes?.any {
        !it.isDefaultRoute && it.gateway?.isAnyLocalAddress != false && it.matches(address)
    }
    return if (local == true) LanAccessDecision.ALLOWED else unavailable
}
