package com.muse.starfieldstacker.ui

import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import com.muse.starfieldstacker.PanoViewModel

/** 全景拼接的进度与结果。 */
@Composable
fun PanoDialog(vm: PanoViewModel) {
    val s = vm.state.value ?: return
    MaterialTheme(colorScheme = darkColorScheme()) {
        Dialog(
            onDismissRequest = { vm.close() },
            properties = DialogProperties(usePlatformDefaultWidth = false, dismissOnClickOutside = false)
        ) {
            Column(
                Modifier.fillMaxSize().background(MaterialTheme.colorScheme.background)
                    .verticalScroll(rememberScrollState()).padding(16.dp),
                verticalArrangement = Arrangement.spacedBy(12.dp)
            ) {
                Text("全景拼接", style = MaterialTheme.typography.titleLarge, color = MaterialTheme.colorScheme.onBackground)
                Text(s.status, color = MaterialTheme.colorScheme.onBackground)
                if (s.busy) {
                    LinearProgressIndicator(Modifier.fillMaxWidth())
                    Text("请保持应用在前台。", style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant)
                }
                s.preview?.let {
                    Image(it.asImageBitmap(), contentDescription = "全景预览",
                        modifier = Modifier.fillMaxWidth().heightIn(max = 420.dp))
                }
                if (s.summary.isNotBlank()) {
                    Text(s.summary, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onBackground)
                }
                Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                    if (s.preview != null) {
                        Button(onClick = { vm.save(false) }, enabled = s.canSave) { Text("保存 JPG") }
                        Button(onClick = { vm.save(true) }, enabled = s.canSave) { Text("保存 PNG") }
                    }
                    if (s.busy && s.preview == null) {
                        OutlinedButton(onClick = { vm.cancel() }) { Text("取消") }
                    } else {
                        OutlinedButton(onClick = { vm.close() }, enabled = !s.busy) { Text("关闭") }
                    }
                }
            }
        }
    }
}
